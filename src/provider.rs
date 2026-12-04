//! The service provider: `TelescopeServiceProvider` and `TelescopeApplicationServiceProvider`.

use std::sync::Arc;

use laravel::config::{Config, Env};
use laravel::container::Registrar;
use laravel::event::Event;
use laravel::foundation::ServiceProvider;
use laravel::model::Model;
use laravel::queue::events::{JobFailed, JobProcessed};
use laravel::time::ToSpan as _;

use crate::config::TelescopeConfig;
use crate::watchers::{self, LogWatcher, RecordRequests, RememberRequestUser, ResolveUser};

type Setting = Arc<dyn Fn(&mut TelescopeConfig) + Send + Sync>;
type Listen = fn(&mut laravel::event::Dispatcher);

/// Registers the [`TelescopeConfig`](crate::TelescopeConfig) section, the migration, the
/// watchers, the dashboard and the `telescope:*` commands:
///
/// ```ignore
/// Application::configure()
///     .with_providers(|providers| {
///         providers.add(
///             TelescopeServiceProvider::new()
///                 .user::<User>()
///                 .watch_model::<Post>()
///                 .auth(|request| Box::pin(async move { request.headers.contains_key("x-admin") })),
///         );
///     })
/// ```
#[derive(Clone, Default)]
pub struct TelescopeServiceProvider {
    settings: Vec<Setting>,
    resolve_user: Option<ResolveUser>,
    models: Vec<Listen>,
    auth: Option<crate::http::AuthUsing>,
}

impl TelescopeServiceProvider {
    /// Creates the provider.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records the logged-in `U` on entries, with an `Auth:{id}` tag.
    #[must_use]
    pub fn user<U>(mut self) -> Self
    where
        U: laravel::auth::Authenticatable + Model + serde::Serialize,
    {
        self.resolve_user = Some(watchers::resolve_user::<U>);
        self
    }

    /// Records `created`, `updated` and `deleted` of `M`: the `ModelWatcher`.
    #[must_use]
    pub fn watch_model<M: Model>(mut self) -> Self {
        self.models.push(|events| {
            events
                .listen(watchers::on_created::<M>)
                .listen(watchers::on_updated::<M>)
                .listen(watchers::on_deleted::<M>);
        });
        self
    }

    /// Who may open the dashboard: `Telescope::auth()`. Without it, only the `local`
    /// environment may.
    #[must_use]
    pub fn auth(
        mut self,
        auth: impl Fn(&http::request::Parts) -> futures_util::future::BoxFuture<'_, bool> + Send + Sync + 'static,
    ) -> Self {
        self.auth = Some(Arc::new(auth));
        self
    }

    /// Uses the dark theme: `Telescope::night()`.
    #[must_use]
    pub fn night(self) -> Self {
        self.setting(|config| config.dark_theme = true)
    }

    /// Hides request headers: `Telescope::hideRequestHeaders()`.
    #[must_use]
    pub fn hide_request_headers(self, headers: &[&str]) -> Self {
        let headers: Vec<String> = headers.iter().map(|header| (*header).to_owned()).collect();
        self.setting(move |config| config.hidden_request_headers.extend(headers.iter().cloned()))
    }

    /// Hides request parameters: `Telescope::hideRequestParameters()`.
    #[must_use]
    pub fn hide_request_parameters(self, parameters: &[&str]) -> Self {
        let parameters: Vec<String> = parameters.iter().map(|parameter| (*parameter).to_owned()).collect();
        self.setting(move |config| config.hidden_request_parameters.extend(parameters.iter().cloned()))
    }

    /// Hides response parameters: `Telescope::hideResponseParameters()`.
    #[must_use]
    pub fn hide_response_parameters(self, parameters: &[&str]) -> Self {
        let parameters: Vec<String> = parameters.iter().map(|parameter| (*parameter).to_owned()).collect();
        self.setting(move |config| config.hidden_response_parameters.extend(parameters.iter().cloned()))
    }

    fn setting(mut self, setting: impl Fn(&mut TelescopeConfig) + Send + Sync + 'static) -> Self {
        self.settings.push(Arc::new(setting));
        self
    }
}

/// Stores the entries of batches nobody flushed, such as of commands and ticks.
async fn flush_stale() -> laravel::Result<()> {
    let entries = crate::entry::take_stale(5);
    crate::storage::EntriesRepository.store(entries).await
}

laravel::db::migrations!(fn migrations = "database/migrations");

impl ServiceProvider for TelescopeServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
        let section = config.section_mut::<TelescopeConfig>();
        for setting in &self.settings {
            setting(section);
        }
    }

    fn register(&self, app: &mut Registrar) {
        app.migrations().add(migrations());
        app.discover(env!("CARGO_CRATE_NAME"));
        if let Some(auth) = &self.auth {
            app.instance(crate::http::DashboardAuth(auth.clone()));
        }
        let config = app.config().section::<TelescopeConfig>().clone();
        if !config.enabled {
            return;
        }

        app.middleware().append(RecordRequests);
        let remember = RememberRequestUser {
            resolve: self.resolve_user,
        };
        app.middleware().web(|web| {
            web.append(remember);
        });
        app.middleware().api(|api| {
            api.append(remember);
        });

        app.errors().report_all(watchers::record_exception);
        app.logging().layer(LogWatcher);
        app.events()
            .listen(async |event: Event<JobProcessed>| watchers::on_job_processed(event).await)
            .listen(async |event: Event<JobFailed>| watchers::on_job_failed(event).await);
        for listen in &self.models {
            listen(app.events());
        }
        app.ticks()
            .every(5.seconds(), flush_stale)
            .name("telescope-flush")
            .run_on_shutdown();

        app.routing().web(move |route| crate::http::routes(route, &config));
    }

    async fn boot(&self, app: &laravel::container::Container) -> laravel::Result<()> {
        if app.config().section::<TelescopeConfig>().enabled {
            app.resolve::<laravel::db::DatabaseManager>()
                .await?
                .listen(watchers::record_query);
        }
        Ok(())
    }
}

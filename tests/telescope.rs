//! A port of the PHP package's feature tests, where they map: the watchers that record requests,
//! queries, exceptions, logs and models, the dashboard's API and the commands.

use laravel::auth::{Authenticatable, RememberToken};
use laravel::hash::PasswordHash;
use laravel::model::{self, create, model};
use laravel::routing::Params;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use laravel_telescope::{EntriesRepository, EntryQueryOptions, TelescopeServiceProvider};
use serde_json::json;
use tracing_subscriber::layer::SubscriberExt as _;

#[model]
#[derive(Authenticatable)]
pub struct User {
    pub id: i64,
    pub name: String,
    pub email: String,
    #[serde(skip)]
    pub password: PasswordHash,
    #[serde(skip)]
    pub remember_token: Option<RememberToken>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

async fn log_in(auth: laravel::auth::Auth<User>, Params(id): Params<i64>) -> laravel::Result<&'static str> {
    let user = User::query().find_or_fail(id).await?;
    auth.login(&user).await?;
    Ok("logged in")
}

async fn users() -> laravel::Result<String> {
    let count = User::query()
        .filter(User::email.eq("taylor@laravel.com"))
        .count()
        .await?;
    // Tests don't install the application's subscriber, so the watcher's layer is installed here.
    let subscriber = tracing_subscriber::registry().with(laravel_telescope::LogWatcher);
    tracing::subscriber::with_default(subscriber, || {
        tracing::error!(count, "Counted the users");
        tracing::info!("Below the level");
    });
    Ok(format!("{count} users"))
}

async fn fail() -> laravel::Result<String> {
    Err(laravel::Error::msg("Something broke"))
}

/// SQLite in memory, or the database in `DATABASE_URL` (run the tests with `--features mysql` or
/// `--features postgres` for those drivers).
fn database_url() -> String {
    std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite::memory:".to_owned())
}

/// Sets the request's CSP nonce from an `x-csp-nonce` header, as an application's CSP middleware
/// would, with `laravel_telescope::csp_nonce` (`Telescope::cspNonce()`).
#[derive(Debug, Clone, Copy)]
struct CspNonce;

impl laravel::http::Middleware for CspNonce {
    async fn handle(
        &self,
        request: laravel::http::Request,
        next: laravel::http::Next,
    ) -> laravel::Result<laravel::http::Response> {
        if let Some(nonce) = request.header("x-csp-nonce") {
            laravel_telescope::csp_nonce(nonce.to_owned());
        }
        Ok(next.run(request).await)
    }
}

fn app() -> Application {
    app_authorizing("x-telescope")
}

laravel::db::migrations!(fn migrations = "tests/database/migrations");

/// The test application, whose `auth()` callback allows requests with the `header` header.
fn app_authorizing(header: &'static str) -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("DATABASE_URL", database_url())])
        .with_envs([
            ("APP_URL", "http://localhost"),
            ("APP_NAME", "Rivervo"),
            ("APP_KEY", "base64:2fl+Ktvkfl+Fuz4Qp/A75G2RTiWVA/ZoKZvp6fiiM10="),
            ("CACHE_STORE", "memory"),
        ])
        .with_providers(|providers| {
            providers.add(
                TelescopeServiceProvider::new()
                    .user::<User>()
                    .watch_model::<User>()
                    .auth(move |request| Box::pin(async move { request.headers.contains_key(header) })),
            );
        })
        .with_middleware(|middleware, _| {
            middleware.append(CspNonce);
        })
        .with_auth(|auth, _| {
            auth.session::<model::Users<User>>();
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/login/{id}", log_in);
                route.post("/users", users);
                route.get("/users", users);
                route.get("/fail", fail);
                route.get("/register", register);
            });
        })
        .with_migrations(migrations())
        .refresh_database()
        .create()
}

async fn user() -> User {
    create!(User {
        name: "Taylor",
        email: "taylor@laravel.com",
        password: "secret"
    })
    .await
    .expect("a user")
}

async fn entries(kind: &str) -> Vec<laravel_telescope::EntryResult> {
    EntriesRepository
        .get(
            Some(kind),
            &EntryQueryOptions {
                limit: -1,
                ..EntryQueryOptions::default()
            },
        )
        .await
        .expect("entries")
}

#[laravel::test(app = app)]
async fn records_requests_with_their_queries_and_logs(app: Application) -> laravel::Result<()> {
    let user = user().await;
    let login = app.get(format!("/login/{}", user.id)).await;
    login.assert_ok();
    let listed = app.get("/users").with_cookies_from(&login).await;
    app.post("/users")
        .with_cookies_from(&listed)
        .form([("password", "secret"), ("name", "Taylor")])
        .header("authorization", "Bearer secret")
        .await;

    let requests = entries("request").await;
    let request = requests
        .iter()
        .find(|entry| entry.content["method"] == "POST")
        .expect("the POST request");
    let content = &request.content;
    assert_eq!(content["uri"], "/users");
    assert_eq!(content["response_status"], 200);
    assert_eq!(content["payload"]["password"], "********");
    assert_eq!(content["payload"]["name"], "Taylor");
    assert_eq!(content["headers"]["authorization"], "********");
    assert!(content.get("hostname").is_some());

    let get = requests
        .iter()
        .find(|entry| entry.content["method"] == "GET" && entry.content["uri"] == "/users")
        .expect("the GET request");
    assert_eq!(get.content["response"], "1 users");
    assert_eq!(get.content["user"]["email"], "taylor@laravel.com");
    assert!(get.tags.is_empty(), "lists don't load tags");

    let batch = EntriesRepository
        .get(
            None,
            &EntryQueryOptions {
                batch_id: Some(get.batch_id.clone()),
                limit: -1,
                ..EntryQueryOptions::default()
            },
        )
        .await?;
    let query = batch
        .iter()
        .find(|entry| entry.entry_type == "query")
        .expect("the request's query");
    // Laravel Rust shows listeners only values bound with `bind_visible`.
    assert!(query.content["sql"].as_str().unwrap().contains("users"));
    assert!(query.content["hash"].is_string());
    assert!(query.content["connection"].is_string());
    let log = batch
        .iter()
        .find(|entry| entry.entry_type == "log")
        .expect("the request's log");
    assert_eq!(log.content["level"], "error");
    assert_eq!(log.content["message"], "Counted the users");
    assert_eq!(log.content["context"]["count"], 1);
    assert_eq!(
        batch.iter().filter(|entry| entry.entry_type == "log").count(),
        1,
        "info is below `error`"
    );

    let found = EntriesRepository.find(&get.id).await?;
    assert!(found.tags.contains(&format!("Auth:{}", user.id)));
    Ok(())
}

#[laravel::test(app = app)]
async fn records_exceptions_and_resolves_them(app: Application) -> laravel::Result<()> {
    app.get("/fail").await.assert_status(500);
    app.get("/fail").await.assert_status(500);

    let exceptions = entries("exception").await;
    assert_eq!(exceptions.len(), 1, "earlier occurrences leave the index");
    let exception = &exceptions[0];
    assert_eq!(exception.content["message"], "Something broke");
    assert_eq!(exception.content["occurrences"], 2);
    assert!(exception.content["file"].as_str().unwrap().ends_with("telescope.rs"));
    assert!(
        exception.content["line_preview"]
            .as_object()
            .is_some_and(|preview| !preview.is_empty())
    );

    let response = app
        .put(format!("/telescope/telescope-api/exceptions/{}", exception.id))
        .header("x-telescope", "1")
        .json(json!({ "resolved_at": "now" }))
        .await;
    response.assert_ok();
    assert!(response.json()["entry"]["content"]["resolved_at"].is_string());
    Ok(())
}

async fn register() -> laravel::Result<&'static str> {
    let mut user = user().await;
    model::update!(user { name: "Taylor Otwell" }).await?;
    Ok("registered")
}

#[laravel::test(app = app)]
async fn records_models(app: Application) -> laravel::Result<()> {
    app.get("/register").await.assert_ok();
    let models = entries("model").await;
    let actions: Vec<&str> = models
        .iter()
        .rev()
        .map(|entry| entry.content["action"].as_str().unwrap())
        .collect();
    assert_eq!(actions, ["created", "updated"]);
    assert_eq!(models[1].content["model"], "User:1");
    assert!(models[0].content["changes"].get("name").is_some());
    Ok(())
}

#[laravel::test(app = app)]
async fn serves_the_dashboard_to_authorized_requests(app: Application) -> laravel::Result<()> {
    app.get("/telescope").await.assert_status(403);
    let page = app.get("/telescope/requests").header("x-telescope", "1").await;
    page.assert_ok();
    let html = page.text();
    assert!(html.contains("<title>Telescope - Rivervo</title>"));
    let start = html.find("window.Telescope = ").expect("the script variables");
    assert_eq!(
        &html[start..start + 80],
        "window.Telescope = {\"path\":\"telescope\",\"timezone\":\"UTC\",\"recording\":true};\n    v"
    );
    assert!(!html.contains("__TELESCOPE_"));
    Ok(())
}

#[laravel::test(app = app)]
async fn the_dashboard_tags_carry_the_csp_nonce(app: Application) -> laravel::Result<()> {
    let page = app
        .get("/telescope")
        .header("x-telescope", "1")
        .header("x-csp-nonce", "r4nd\"om<")
        .await;
    page.assert_ok();
    let html = page.text();
    assert_eq!(html.matches("<style nonce=\"r4nd&quot;om&lt;\">").count(), 2);
    assert_eq!(
        html.matches("<script type=\"module\" nonce=\"r4nd&quot;om&lt;\">")
            .count(),
        1
    );
    assert!(!html.contains("<style>"));
    assert!(!html.contains("<script type=\"module\">"));
    assert!(html.contains("<link href=\"https://fonts.bunny.net/css?family=figtree:300,400,500,600\" rel=\"stylesheet\" nonce=\"r4nd&quot;om&lt;\" />"));

    let page = app.get("/telescope").header("x-telescope", "1").await;
    page.assert_ok();
    let html = page.text();
    assert!(!html.contains("<style nonce"));
    assert!(!html.contains("<script type=\"module\" nonce"));
    assert_eq!(html.matches("<style>").count(), 2);
    assert!(
        html.contains(
            "<link href=\"https://fonts.bunny.net/css?family=figtree:300,400,500,600\" rel=\"stylesheet\" />"
        )
    );
    assert!(html.contains("<script type=\"module\">\n    window.Telescope = "));
    Ok(())
}

#[laravel::test(app = app)]
async fn each_application_keeps_its_own_auth_callback(app: Application) -> laravel::Result<()> {
    let other = app_authorizing("x-other");
    other.get("/telescope").header("x-other", "1").await.assert_ok();
    other
        .get("/telescope")
        .header("x-telescope", "1")
        .await
        .assert_status(403);
    app.get("/telescope").header("x-telescope", "1").await.assert_ok();
    app.get("/telescope").header("x-other", "1").await.assert_status(403);
    Ok(())
}

#[laravel::test(app = app)]
async fn lists_entries_through_the_api(app: Application) -> laravel::Result<()> {
    user().await;
    app.get("/users").await.assert_ok();

    let response = app
        .post("/telescope/telescope-api/requests")
        .header("x-telescope", "1")
        .json(json!({ "take": 50 }))
        .await;
    response.assert_ok().assert_json_path("status", "enabled");
    let body = response.json();
    let entry = &body["entries"][0];
    assert_eq!(entry["type"], "request");
    assert!(entry["sequence"].is_number());
    // `Y-m-d H:i:s`, read from MySQL's date and time column...
    let created_at = entry["created_at"].as_str().unwrap_or_default();
    assert_eq!(created_at.len(), 19, "{created_at}");
    assert!(
        created_at.parse::<laravel::time::civil::DateTime>().is_ok(),
        "{created_at}"
    );
    let today = laravel::now().timestamp().strftime("%Y-%m-%d").to_string();
    assert!(created_at.starts_with(&today), "{created_at}");

    let id = entry["id"].as_str().unwrap();
    let shown = app
        .get(format!("/telescope/telescope-api/requests/{id}"))
        .header("x-telescope", "1")
        .await;
    shown.assert_ok();
    let shown = shown.json();
    assert_eq!(shown["entry"]["id"], id);
    assert!(shown["entry"]["sequence"].is_null());
    assert!(
        shown["batch"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["type"] == "query")
    );

    app.post("/telescope/telescope-api/views")
        .header("x-telescope", "1")
        .json(json!({}))
        .await
        .assert_json_path("status", "off");
    app.get("/telescope/telescope-api/requests/nope")
        .header("x-telescope", "1")
        .await
        .assert_status(404);
    Ok(())
}

/// PHP records and reads `$request->input()`, which holds the query string: a `GET` request's
/// parameters are its payload, and the API reads its options and tags from the URL too.
#[laravel::test(app = app)]
async fn the_query_string_is_part_of_the_input(app: Application) -> laravel::Result<()> {
    user().await;
    app.get("/users?search=tay&filter[role]=admin&password=secret")
        .await
        .assert_ok();
    let requests = entries("request").await;
    let request = requests
        .iter()
        .find(|entry| entry.content["method"] == "GET")
        .expect("the GET request");
    assert_eq!(
        request.content["payload"],
        json!({ "search": "tay", "filter": { "role": "admin" }, "password": "********" })
    );

    app.get("/users").await.assert_ok();
    let api = |path: &str| format!("/telescope/telescope-api/{path}");
    let listed = app
        .post(api("requests?take=1"))
        .header("x-telescope", "1")
        .json(json!({}))
        .await;
    listed.assert_ok();
    assert_eq!(listed.json()["entries"].as_array().map(Vec::len), Some(1));

    app.post(api("monitored-tags?tag=Auth%3A1"))
        .header("x-telescope", "1")
        .await
        .assert_ok();
    app.get(api("monitored-tags"))
        .header("x-telescope", "1")
        .await
        .assert_json(json!({ "tags": ["Auth:1"] }));
    app.post(api("monitored-tags/delete?tag=Auth%3A1"))
        .header("x-telescope", "1")
        .await
        .assert_ok();
    app.get(api("monitored-tags"))
        .header("x-telescope", "1")
        .await
        .assert_json(json!({ "tags": [] }));
    Ok(())
}

#[laravel::test(app = app)]
async fn monitors_tags_toggles_recording_and_clears(app: Application) -> laravel::Result<()> {
    let api = |path: &str| format!("/telescope/telescope-api/{path}");
    app.post(api("monitored-tags"))
        .header("x-telescope", "1")
        .json(json!({ "tag": "Auth:1" }))
        .await
        .assert_ok();
    app.get(api("monitored-tags"))
        .header("x-telescope", "1")
        .await
        .assert_json(json!({ "tags": ["Auth:1"] }));
    app.post(api("monitored-tags/delete"))
        .header("x-telescope", "1")
        .json(json!({ "tag": "Auth:1" }))
        .await
        .assert_ok();
    app.get(api("monitored-tags"))
        .header("x-telescope", "1")
        .await
        .assert_json(json!({ "tags": [] }));

    app.post(api("toggle-recording"))
        .header("x-telescope", "1")
        .await
        .assert_ok();
    app.post(api("requests"))
        .header("x-telescope", "1")
        .json(json!({}))
        .await
        .assert_json_path("status", "paused");
    app.post(api("toggle-recording"))
        .header("x-telescope", "1")
        .await
        .assert_ok();
    app.post(api("requests"))
        .header("x-telescope", "1")
        .json(json!({}))
        .await
        .assert_json_path("status", "enabled");

    user().await;
    app.get("/users").await.assert_ok();
    assert!(!entries("request").await.is_empty());
    app.delete(api("entries")).header("x-telescope", "1").await.assert_ok();
    assert!(entries("request").await.is_empty());
    Ok(())
}

#[laravel::test(app = app)]
async fn runs_the_commands(app: Application) -> laravel::Result<()> {
    user().await;
    app.get("/users").await.assert_ok();

    app.command("telescope:list request")
        .await
        .assert_successful()
        .assert_output_contains("/users")
        .assert_error_output_contains("Showing 1 entry - No more entries");
    app.command("telescope:list nope")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("Invalid entry type: nope");
    app.command("telescope:list --limit=0")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("The --limit option must be a positive integer.");
    app.command("telescope:show latest:request")
        .await
        .assert_successful()
        .assert_error_output_contains("Request: GET /users -> 200")
        .assert_error_output_contains("Queries - 1 total");
    app.command("telescope:show nope")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("Entry not found: nope");
    let json = app.command("telescope:show latest:request --json").await;
    json.assert_successful();

    app.command("telescope:pause")
        .await
        .assert_successful()
        .assert_error_output_contains("Telescope watchers paused successfully.");
    app.command("telescope:resume")
        .await
        .assert_successful()
        .assert_error_output_contains("Telescope watchers resumed successfully.");
    app.command("telescope:prune --hours=1")
        .await
        .assert_successful()
        .assert_error_output_contains("0 entries pruned.");
    app.command("telescope:prune --hours=0")
        .await
        .assert_successful()
        .assert_error_output_contains("entries pruned.");
    app.command("telescope:clear")
        .await
        .assert_successful()
        .assert_error_output_contains("Telescope entries cleared!");
    assert!(entries("request").await.is_empty());
    Ok(())
}

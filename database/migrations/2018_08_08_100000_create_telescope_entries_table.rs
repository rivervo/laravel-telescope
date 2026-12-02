use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("telescope_entries", |table| {
            table.big_increments("sequence");
            table.uuid("uuid");
            table.uuid("batch_id");
            table.string("family_hash").nullable();
            table.boolean("should_display_on_index").default(true);
            table.string("type").length(20);
            table.long_text("content");
            table.date_time("created_at").nullable();
            table.unique("uuid");
            table.index("batch_id");
            table.index("family_hash");
            table.index("created_at");
            table.index(["type", "should_display_on_index"]);
        })
        .await?;

    tx.schema()
        .create("telescope_entries_tags", |table| {
            table.uuid("entry_uuid");
            table.string("tag");
            table.primary(["entry_uuid", "tag"]);
            table.index("tag");
            table.foreign("entry_uuid").references("telescope_entries", "uuid").cascade_on_delete();
        })
        .await?;

    tx.schema()
        .create("telescope_monitoring", |table| {
            table.string("tag").primary();
        })
        .await
}

//! Sign-in history with the place each address was in at the time, and what
//! the checks for newer location databases led to.
use super::*;

pub struct Migration;
impl MigrationName for Migration {
    fn name(&self) -> &str {
        "login_records_v1"
    }
}
#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        if !m.has_column("platform_state", "geoip_config").await? {
            m.alter_table(
                Table::alter()
                    .table(Alias::new("platform_state"))
                    .add_column(long_text("geoip_config", m.get_database_backend()).null())
                    .to_owned(),
            )
            .await?;
        }
        if !m.has_column("platform_state", "geoip_requested_at").await? {
            m.alter_table(
                Table::alter()
                    .table(Alias::new("platform_state"))
                    .add_column(
                        ColumnDef::new(Alias::new("geoip_requested_at"))
                            .big_integer()
                            .not_null()
                            .default(0),
                    )
                    .to_owned(),
            )
            .await?;
        }
        let text = |name: &str, length: u32| {
            ColumnDef::new(Alias::new(name))
                .string_len(length)
                .not_null()
                .default("")
                .to_owned()
        };
        m.create_table(
            create_table("login_records", m.get_database_backend())
                .col(
                    ColumnDef::new(Alias::new("id"))
                        .big_integer()
                        .not_null()
                        .primary_key(),
                )
                .col(
                    ColumnDef::new(Alias::new("user_id"))
                        .big_integer()
                        .not_null(),
                )
                .col(text("result", 16))
                .col(text("method", 16))
                .col(text("reason", 32))
                .col(text("ip", 64))
                .col(text("user_agent", 255))
                .col(text("country", 2))
                .col(text("region", 128))
                .col(text("city", 128))
                .col(
                    ColumnDef::new(Alias::new("created_at"))
                        .big_integer()
                        .not_null(),
                )
                .to_owned(),
        )
        .await?;
        for (name, columns) in [
            ("login_record_user", &["user_id", "created_at"][..]),
            ("login_record_result", &["result", "created_at"][..]),
            ("login_record_time", &["created_at"][..]),
        ] {
            if !m.has_index("login_records", name).await? {
                let mut index = Index::create();
                index.name(name).table(Alias::new("login_records"));
                for column in columns {
                    index.col(Alias::new(*column));
                }
                m.create_index(index.to_owned()).await?;
            }
        }
        let number = |name: &str| {
            ColumnDef::new(Alias::new(name))
                .big_integer()
                .not_null()
                .default(0)
                .to_owned()
        };
        m.create_table(
            create_table("geoip_updates", m.get_database_backend())
                .col(
                    ColumnDef::new(Alias::new("id"))
                        .big_integer()
                        .not_null()
                        .primary_key(),
                )
                .col(number("worker_id"))
                .col(text("hostname", 255))
                .col(text("name", 32))
                .col(text("origin", 16))
                .col(text("result", 16))
                .col(number("built_before"))
                .col(number("built_at"))
                .col(text("source", 255))
                .col(ColumnDef::new(Alias::new("detail")).text().not_null())
                .col(number("duration_ms"))
                .col(number("created_at"))
                .to_owned(),
        )
        .await?;
        if !m.has_index("geoip_updates", "geoip_update_time").await? {
            m.create_index(
                Index::create()
                    .name("geoip_update_time")
                    .table(Alias::new("geoip_updates"))
                    .col(Alias::new("created_at"))
                    .to_owned(),
            )
            .await?;
        }
        Ok(())
    }
    async fn down(&self, _: &SchemaManager) -> Result<(), DbErr> {
        Err(DbErr::Custom(
            "Sign-in history is retained on application rollback".into(),
        ))
    }
}

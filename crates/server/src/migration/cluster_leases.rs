//! What the servers of a cluster hold for a while. Only a new table: older
//! versions neither read nor need it.
use super::*;

pub struct Migration;
impl MigrationName for Migration {
    fn name(&self) -> &str {
        "cluster_leases_v1"
    }
}
#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        let backend = m.get_database_backend();
        let number = |name: &str| {
            ColumnDef::new(Alias::new(name))
                .big_integer()
                .not_null()
                .default(0)
                .to_owned()
        };
        let mut leases = create_table("cluster_leases", backend);
        leases
            .col(
                ColumnDef::new(Alias::new("name"))
                    .string_len(191)
                    .not_null()
                    .primary_key(),
            )
            .col(long_text("value", backend).not_null().to_owned())
            .col(
                ColumnDef::new(Alias::new("fence"))
                    .string_len(64)
                    .not_null()
                    .default(""),
            )
            .col(
                ColumnDef::new(Alias::new("member"))
                    .string_len(64)
                    .not_null()
                    .default(""),
            );
        for name in [
            "revision",
            "expires_at",
            "expires_by",
            "created_at",
            "created_by",
            "updated_at",
            "updated_by",
        ] {
            leases.col(number(name));
        }
        m.create_table(leases).await?;
        if !m
            .has_index("cluster_leases", "cluster_lease_expiry")
            .await?
        {
            m.create_index(
                Index::create()
                    .name("cluster_lease_expiry")
                    .table(Alias::new("cluster_leases"))
                    .col(Alias::new("expires_at"))
                    .to_owned(),
            )
            .await?;
        }
        Ok(())
    }
    async fn down(&self, _: &SchemaManager) -> Result<(), DbErr> {
        Err(DbErr::Custom(
            "Cluster leases are retained on application rollback".into(),
        ))
    }
}

//! The cluster this server belongs to, its hosts, and the tokens with which
//! further hosts join. Only new tables: older versions neither read nor need
//! them.
use super::*;

pub struct Migration;
impl MigrationName for Migration {
    fn name(&self) -> &str {
        "cluster_members_v1"
    }
}
#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        let backend = m.get_database_backend();
        let id = || {
            ColumnDef::new(Alias::new("id"))
                .big_integer()
                .not_null()
                .primary_key()
                .to_owned()
        };
        let number = |name: &str| {
            ColumnDef::new(Alias::new(name))
                .big_integer()
                .not_null()
                .default(0)
                .to_owned()
        };
        let text = |name: &str, length: u32| {
            ColumnDef::new(Alias::new(name))
                .string_len(length)
                .not_null()
                .default("")
                .to_owned()
        };
        let long = |name: &str| long_text(name, backend).not_null().to_owned();
        m.create_table(
            create_table("cluster_info", backend)
                .col(id())
                .col(text("cluster_id", 64))
                .col(long("ca_certificate"))
                .col(long("spec"))
                .col(number("version"))
                .col(number("created_at"))
                .col(number("created_by"))
                .col(number("updated_at"))
                .col(number("updated_by"))
                .to_owned(),
        )
        .await?;
        m.create_table(
            create_table("cluster_nodes", backend)
                .col(id())
                .col(text("name", 128))
                .col(text("role", 16))
                .col(text("state", 16))
                .col(long("place"))
                .col(text("domain", 253))
                .col(text("public_key", 130))
                .col(long("certificate"))
                .col(text("certificate_serial", 64))
                .col(number("certificate_until"))
                .col(long("host_token"))
                .col(number("host_id"))
                .col(long("paths"))
                .col(number("seen_at"))
                .col(number("seen_by"))
                .col(number("removed_at"))
                .col(number("removed_by"))
                .col(number("created_at"))
                .col(number("created_by"))
                .col(number("updated_at"))
                .col(number("updated_by"))
                .to_owned(),
        )
        .await?;
        m.create_table(
            create_table("cluster_tokens", backend)
                .col(id())
                .col(text("token_hash", 64))
                .col(text("public_key", 130))
                .col(number("node_id"))
                .col(number("expires_at"))
                .col(number("expires_by"))
                .col(number("used_at"))
                .col(number("used_by"))
                .col(number("created_at"))
                .col(number("created_by"))
                .col(number("updated_at"))
                .col(number("updated_by"))
                .to_owned(),
        )
        .await?;
        for (table, name, column) in [
            ("cluster_nodes", "cluster_node_key", "public_key"),
            ("cluster_tokens", "cluster_token_hash", "token_hash"),
        ] {
            if !m.has_index(table, name).await? {
                m.create_index(
                    Index::create()
                        .name(name)
                        .table(Alias::new(table))
                        .col(Alias::new(column))
                        .unique()
                        .to_owned(),
                )
                .await?;
            }
        }
        Ok(())
    }
    async fn down(&self, _: &SchemaManager) -> Result<(), DbErr> {
        Err(DbErr::Custom(
            "Cluster members are retained on application rollback".into(),
        ))
    }
}

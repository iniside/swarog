use sqlx::PgConnection;

use super::{me_view_of, MeColumns, Store};

impl Store {
    pub async fn update_profile_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
        profile_name: Option<&str>,
        show_profile_name: bool,
    ) -> Result<Option<accountsapi::MeView>, sqlx::Error> {
        let row: Option<MeColumns> = sqlx::query_as(
            "UPDATE accounts.users p \
                SET profile_name = $2, show_profile_name = $3 \
              WHERE p.id = $1::uuid \
             RETURNING p.id::text, p.display_name, p.discriminator, \
                       p.profile_name, p.show_profile_name, \
                       coalesce((SELECT array_agg(i.provider ORDER BY i.provider, i.subject) \
                                   FROM accounts.identities i WHERE i.user_id = p.id), '{}'), \
                       coalesce((SELECT array_agg(i.subject ORDER BY i.provider, i.subject) \
                                   FROM accounts.identities i WHERE i.user_id = p.id), '{}')",
        )
        .bind(user_id)
        .bind(profile_name)
        .bind(show_profile_name)
        .fetch_optional(&mut *conn)
        .await?;
        Ok(row.map(me_view_of))
    }
}

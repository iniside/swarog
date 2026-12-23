//! The user's read of their own list.

use opsapi::{Error, Identity};
use wishesapi::{MyList, Wish};

use crate::service::{caller, internal, Service};

const MY_LIST_SQL: &str = "SELECT product_id, \
            to_char(added_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') \
       FROM wishes.items \
      WHERE user_id = $1 AND NOT EXISTS (SELECT 1 FROM wishes.purged_users WHERE user_id = $1) \
      ORDER BY added_at DESC, product_id";

impl Service {
    pub(crate) async fn read_my_list(&self, identity: &Identity) -> Result<MyList, Error> {
        let user = caller(identity, "my list")?;
        let rows: Vec<(String, String)> = sqlx::query_as(MY_LIST_SQL)
            .bind(user)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let items = rows
            .into_iter()
            .map(|(product_id, added_at)| Wish { product_id, added_at })
            .collect();
        Ok(MyList { items })
    }
}

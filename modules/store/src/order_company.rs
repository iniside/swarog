//! The company an order was made for, kept with the order as it was then.

use companiesapi::Company;
use opsapi::Error;
use sqlx::PgConnection;
use storeapi::{OrderCompany, OrderCompanyAddress};

use crate::service::internal;

/// A private order has no row.
pub(crate) const ORDER_COMPANY_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.order_companies (
	order_id    text CONSTRAINT order_companies_pkey PRIMARY KEY REFERENCES store.orders (id),
	company_id  text NOT NULL CHECK (company_id <> ''),
	name        text NOT NULL CHECK (name <> ''),
	tax_number  text NOT NULL CHECK (tax_number <> ''),
	line1       text NOT NULL,
	line2       text NOT NULL,
	postal_code text NOT NULL,
	city        text NOT NULL,
	country     text NOT NULL
);
"#;

const INSERT_SQL: &str = "\
INSERT INTO store.order_companies \
  (order_id, company_id, name, tax_number, line1, line2, postal_code, city, country) \
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)";

/// Keeps the company of a new order in the transaction that makes the order.
pub(crate) async fn store_on(conn: &mut PgConnection, order_id: &str, company: &Company) -> Result<(), Error> {
    let address = &company.address;
    sqlx::query(INSERT_SQL)
        .bind(order_id)
        .bind(&company.id)
        .bind(&company.name)
        .bind(&company.tax_number)
        .bind(&address.line1)
        .bind(&address.line2)
        .bind(&address.postal_code)
        .bind(&address.city)
        .bind(&address.country)
        .execute(conn)
        .await
        .map_err(internal)?;
    Ok(())
}

/// The columns of `store.order_companies` beside an order; all are null for a private one.
#[derive(sqlx::FromRow)]
pub(crate) struct CompanyColumns {
    company_id: Option<String>,
    company_name: Option<String>,
    company_tax_number: Option<String>,
    company_line1: Option<String>,
    company_line2: Option<String>,
    company_postal_code: Option<String>,
    company_city: Option<String>,
    company_country: Option<String>,
}

impl CompanyColumns {
    pub(crate) fn company(self) -> Option<OrderCompany> {
        Some(OrderCompany {
            id: self.company_id?,
            name: self.company_name?,
            tax_number: self.company_tax_number?,
            address: OrderCompanyAddress {
                line1: self.company_line1?,
                line2: self.company_line2?,
                postal_code: self.company_postal_code?,
                city: self.company_city?,
                country: self.company_country?,
            },
        })
    }
}

#[cfg(test)]
#[path = "order_company_tests.rs"]
pub(crate) mod tests;

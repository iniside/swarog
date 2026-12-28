//! `companies` — the companies that buy in the shop and the people in them. It requires
//! `accounts`, which knows whether an account exists and which email it verified.
//!
//! `Buyer` tells a customer the companies they may buy for (`reads`), all companies they are in with their role, and
//! the people of one (`people`), and lets a manager change them (`manager`) and invite others by email (`invitations`), the latter only while
//! `COMPANIES_SHOP_BASE_URL` names the shop. Whoever was invited looks at the invitation and accepts it (`accepting`). `CompanyDirectory` tells other modules whether a user may buy for a company,
//! what they are in it and which company has a VAT number. The operator makes and changes companies and says who buys for
//! them (`operator`), on the Companies page of the admin (`admin`). `store.company_approval_changed`
//! leaves a mail to be sent to each person it is told to (`approval_jobs`, its text in `approval_mail`), and a worker hands those to `mail` while the shop has its address (`approval_sending`). `user.deleted` takes the account from its
//! companies, and the `user-purge` schedule clears old invitations (`purge`). The tables, and the rules each writer of them keeps, are described in `schema`.

mod accepting;
mod admin;
mod approval_jobs;
mod approval_mail;
mod approval_sending;
#[doc(hidden)]
pub mod conformance;
mod invitations;
mod invite_mail;
mod manager;
mod operator;
mod operator_people;
mod people;
mod purge;
mod reads;
mod schema;
mod service;
mod tax_number;
mod worker;

pub(crate) use service::Service;

use std::sync::{Arc, Mutex, OnceLock};

use accountsapi::{Contacts, Directory};
use async_trait::async_trait;
use companiesapi::{Buyer, CompanyDirectory};
use lifecycle::{Context, Module};

#[derive(Default)]
pub struct CompaniesModule {
    svc: OnceLock<Arc<Service>>,
    sending: Mutex<Option<worker::Worker>>,
}

impl CompaniesModule {
    pub fn new() -> CompaniesModule {
        CompaniesModule::default()
    }

    fn svc(&self) -> Arc<Service> {
        self.svc.get().expect("companies.register must run before init").clone()
    }
}

#[async_trait]
impl Module for CompaniesModule {
    fn name(&self) -> &str {
        "companies"
    }

    fn requires(&self) -> Vec<String> {
        vec!["accounts".into()]
    }

    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("companies requires a DB pool"))?
            .clone();
        let mut svc = Service::new(pool);
        svc.inviting = invite_mail::Inviting::from_env()?;
        svc.approval_mails_per_hour = invite_mail::mails_per_hour(approval_sending::MAILS_PER_HOUR_ENV)?;
        let _ = svc.bus.set(ctx.bus().clone());
        let svc = Arc::new(svc);
        self.svc
            .set(svc.clone())
            .map_err(|_| anyhow::anyhow!("companies.register ran twice"))?;
        ctx.registry()
            .provide::<dyn Buyer>(companiesapi::buyer_rpc::REGISTRY_KEY, svc.clone());
        ctx.registry()
            .provide::<dyn CompanyDirectory>(companiesapi::company_directory_rpc::REGISTRY_KEY, svc);
        Ok(())
    }

    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("companies requires a DB pool"))?;
        schema::ddl(pool).run().await
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        let svc = self.svc();
        let _ = svc.accounts.set(
            ctx.registry()
                .require::<dyn Directory>(accountsapi::directory_rpc::REGISTRY_KEY),
        );
        let _ = svc.contacts.set(
            ctx.registry()
                .require::<dyn Contacts>(accountsapi::contacts_rpc::REGISTRY_KEY),
        );
        ctx.bus().on_tx(
            purge::USER_DELETED_SUB,
            &accountsevents::USER_DELETED,
            |mut delivery, e: accountsevents::UserDeleted| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    purge::purge_user(conn, &e.user_id).await
                })
            },
        );
        ctx.bus().on_tx(
            purge::PERSON_DELETED_SUB,
            &accountsevents::USER_DELETED,
            |mut delivery, e: accountsevents::UserDeleted| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    purge::purge_person(conn, &e.user_id).await
                })
            },
        );
        ctx.bus().on_tx(
            approval_jobs::APPROVAL_MAILS_PURGE_SUB,
            &accountsevents::USER_DELETED,
            |mut delivery, e: accountsevents::UserDeleted| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    approval_jobs::purge_mails(conn, &e.user_id).await
                })
            },
        );
        ctx.bus().on_tx(
            approval_jobs::APPROVAL_CHANGED_SUB,
            &storeevents::COMPANY_APPROVAL_CHANGED,
            |mut delivery, e: storeevents::CompanyApprovalChanged| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    approval_jobs::keep_mails(conn, &e).await
                })
            },
        );
        ctx.bus().on_tx_raw(
            purge::INVITATION_SWEEP_SUB,
            schedulerevents::FIRED.topic(),
            Arc::new(purge::InvitationSweepHandler),
        );

        let provider: Arc<dyn controlplane::Provider> = Arc::new(admin::CompaniesAdmin::new(svc.clone()));
        ctx.contribute(controlplane::PROVIDER_SLOT, provider);
        for op in companiesapi::buyer_rpc::operations(svc.clone()) {
            ctx.contribute(opsapi::SLOT, op.operation);
            ctx.contribute(opsapi::BINDING_SLOT, op.binding);
            ctx.contribute(opsapi::LOCAL_SLOT, op.local);
        }
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| {
                companiesrpc::buyer_rpc::register_server(server, svc.clone());
                companiesrpc::company_directory_rpc::register_server(server, svc);
            }),
        );
        ctx.contribute(opsapi::DESCRIBE_SLOT, companiesrpc::buyer_rpc::describe());
        ctx.contribute(opsapi::DESCRIBE_SLOT, companiesrpc::company_directory_rpc::describe());
        Ok(())
    }

    async fn start(&self, _ctx: &Context) -> anyhow::Result<()> {
        let svc = self.svc();
        let sending = worker::Worker::spawn("sending", move || {
            let svc = svc.clone();
            async move { svc.send_approval_mails().await }
        });
        *self.sending.lock().unwrap() = Some(sending);
        Ok(())
    }

    async fn stop(&self, _ctx: &Context) -> anyhow::Result<()> {
        let sending = self.sending.lock().unwrap().take();
        if let Some(sending) = sending {
            sending.stop().await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod test_support;

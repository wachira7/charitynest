//! The OpenAPI description of the API, served as JSON at `/openapi.json` and as
//! interactive Swagger UI at `/docs`. Request/response schemas are collected
//! automatically from the handlers listed in `paths(...)`.

use utoipa::{
    Modify, OpenApi,
    openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme},
};

use crate::routes::{
    anchors, audit_log, auth, funders, health, invitations, members, orgs, password_reset,
    platform, transactions,
};

#[derive(OpenApi)]
#[openapi(
    info(title = "CharityNest API", version = "0.1.0"),
    paths(
        health::live,
        health::ready,
        auth::register,
        auth::login,
        auth::logout,
        auth::me,
        password_reset::forgot_password,
        password_reset::reset_password,
        orgs::create_org,
        orgs::get_org,
        orgs::update_org,
        orgs::set_approval_threshold,
        orgs::list_currencies,
        audit_log::list_audit_log,
        funders::list_funders,
        funders::create_funder,
        funders::get_funder,
        funders::update_funder,
        transactions::record_transaction,
        transactions::list_transactions,
        transactions::get_transaction,
        transactions::approve_transaction,
        transactions::reject_transaction,
        transactions::withdraw_transaction,
        transactions::reverse_transaction,
        transactions::summary,
        anchors::list_anchors,
        anchors::transaction_proof,
        members::list_members,
        members::change_role,
        members::remove_member,
        invitations::create_invitation,
        invitations::list_invitations,
        invitations::cancel_invitation,
        invitations::preview_invitation,
        invitations::accept_invitation,
        platform::stats,
        platform::list_orgs,
        platform::get_org,
        platform::suspend_org,
        platform::restore_org,
        platform::list_staff,
        platform::add_staff,
        platform::remove_staff,
        platform::platform_audit_log,
    ),
    modifiers(&BearerAuth),
    tags(
        (name = "health", description = "Liveness and readiness"),
        (name = "auth", description = "Accounts and sessions"),
        (name = "organisations", description = "Organisations (tenants)"),
        (name = "members", description = "Members of an organisation and their roles"),
        (name = "funders", description = "Who the organisation's money comes from"),
        (name = "transactions", description = "Money in and out, approvals and totals"),
        (name = "anchoring", description = "Proof that the books haven't been changed"),
        (name = "invitations", description = "Inviting people to join an organisation"),
        (name = "platform", description = "CharityNest staff: organisations, suspensions, staff"),
    )
)]
pub struct ApiDoc;

/// Declares the `bearer` scheme used by `security(("bearer" = []))` on handlers,
/// which adds the "Authorize" button to Swagger UI.
struct BearerAuth;

impl Modify for BearerAuth {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        let components = openapi.components.get_or_insert_with(Default::default);
        components.add_security_scheme(
            "bearer",
            SecurityScheme::Http(HttpBuilder::new().scheme(HttpAuthScheme::Bearer).build()),
        );
    }
}

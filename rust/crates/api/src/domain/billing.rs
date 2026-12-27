//! Billing domain rules.
//!
//! This module owns pure billing request and lifecycle policies that are
//! independent of repositories, Stripe clients, and HTTP route DTOs.

use std::collections::BTreeMap;

use agentforge_core::{AppError, AppResult, ErrorKind, UserId};
use chrono::{DateTime, Utc};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::domain::dependency_error::log_dependency_failure;

/// Valid subscription statuses.
const VALID_STATUSES: &[&str] =
    &["active", "past_due", "canceled", "trialing", "unpaid", "incomplete", "incomplete_expired", "paused"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlanPriceView {
    monthly: i64,
    yearly: i64,
    currency: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BillingPlanView {
    id: Uuid,
    name: String,
    description: String,
    features: BTreeMap<String, bool>,
    limits: BTreeMap<String, i64>,
    price: PlanPriceView,
    popular: bool,
}

impl BillingPlanView {
    pub(crate) fn from_plan_parts(
        id: Uuid,
        name: String,
        features: &Value,
        max_agents: i32,
        max_events_per_day: i32,
        max_storage_mb: i32,
    ) -> Self {
        let lower_name = name.to_ascii_lowercase();
        let (monthly, yearly, popular) = match lower_name.as_str() {
            "free" => (0, 0, false),
            "pro" => (25, 250, false),
            "team" => (60, 600, true),
            "business" => (120, 1200, false),
            "enterprise" => (-1, -1, false),
            _ => (0, 0, false),
        };

        let features = features
            .as_object()
            .map(|object| {
                object.iter().filter_map(|(key, value)| value.as_bool().map(|flag| (key.clone(), flag))).collect()
            })
            .unwrap_or_default();

        let limits = BTreeMap::from([
            ("maxAgents".to_string(), max_agents as i64),
            ("maxEventsPerDay".to_string(), max_events_per_day as i64),
            ("maxStorageMB".to_string(), max_storage_mb as i64),
        ]);

        Self {
            id,
            name: name.clone(),
            description: format!("{name} plan"),
            features,
            limits,
            price: PlanPriceView { monthly, yearly, currency: "usd".to_string() },
            popular,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SubscriptionView {
    id: Uuid,
    plan_id: Uuid,
    status: String,
    current_period_start: Option<DateTime<Utc>>,
    current_period_end: Option<DateTime<Utc>>,
    cancel_at_period_end: bool,
    canceled_at: Option<DateTime<Utc>>,
}

impl SubscriptionView {
    pub(crate) fn new(
        id: Uuid,
        plan_id: Uuid,
        status: String,
        current_period_start: Option<DateTime<Utc>>,
        current_period_end: Option<DateTime<Utc>>,
        cancel_at_period_end: bool,
        canceled_at: Option<DateTime<Utc>>,
    ) -> Self {
        Self { id, plan_id, status, current_period_start, current_period_end, cancel_at_period_end, canceled_at }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BillingSubscriptionProjection {
    pub(crate) subscription: Option<SubscriptionView>,
    pub(crate) plan: Option<BillingPlanView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InvoiceView {
    id: Uuid,
    status: String,
    amount_due: i32,
    amount_paid: i32,
    total: i32,
    currency: String,
    paid_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

impl InvoiceView {
    pub(crate) fn new(
        id: Uuid,
        status: String,
        amount_cents: i32,
        currency: String,
        paid_at: Option<DateTime<Utc>>,
        created_at: DateTime<Utc>,
    ) -> Self {
        let amount_paid = if status == "paid" { amount_cents } else { 0 };
        Self {
            id,
            status,
            amount_due: amount_cents.saturating_sub(amount_paid),
            amount_paid,
            total: amount_cents,
            currency,
            paid_at,
            created_at,
        }
    }
}

#[derive(Debug, Clone)]
pub struct StripeSubscriptionSnapshot {
    pub id: String,
    pub customer_id: Option<String>,
    pub status: String,
    pub current_period_start: Option<DateTime<Utc>>,
    pub current_period_end: Option<DateTime<Utc>>,
    pub cancel_at_period_end: bool,
    pub canceled_at: Option<DateTime<Utc>>,
    pub metadata: BTreeMap<String, String>,
    pub price_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct StripeInvoiceSnapshot {
    pub id: String,
    pub customer_id: Option<String>,
    pub subscription_id: Option<String>,
    pub amount_cents: i32,
    pub currency: String,
    pub status: String,
    pub paid_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct StripeEvent {
    #[serde(rename = "type")]
    pub event_type: String,
    pub data: StripeEventData,
}

#[derive(Debug, Deserialize)]
pub struct StripeEventData {
    pub object: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UsageMetricView {
    metric: String,
    current: i64,
    limit: i64,
    percent_used: i64,
}

impl UsageMetricView {
    pub(crate) fn new(metric: impl Into<String>, current: i64, limit: i64, percent_used: i64) -> Self {
        Self { metric: metric.into(), current, limit, percent_used }
    }
}

pub(crate) fn billing_data_response<T: Serialize>(data: T) -> Value {
    json!({ "ok": true, "data": data })
}

pub(crate) fn billing_plans_response(plans: Vec<BillingPlanView>) -> Value {
    json!({ "ok": true, "data": &plans, "plans": plans })
}

pub(crate) fn billing_subscription_response(projection: BillingSubscriptionProjection) -> Value {
    json!({
        "ok": true,
        "data": &projection.subscription,
        "subscription": projection.subscription,
        "plan": projection.plan,
    })
}

pub(crate) fn billing_checkout_response(session_id: String, url: String) -> Value {
    json!({ "ok": true, "data": &url, "agentId": session_id, "url": url })
}

pub(crate) fn billing_portal_response(url: String) -> Value {
    json!({ "ok": true, "data": &url, "url": url })
}

pub(crate) fn billing_subscription_data_response<T: Serialize>(subscription: T) -> Value {
    json!({ "ok": true, "data": &subscription, "subscription": subscription })
}

pub(crate) fn billing_usage_response(usage: Vec<UsageMetricView>) -> Value {
    json!({ "ok": true, "data": &usage, "usage": usage })
}

pub(crate) fn billing_invoices_response(invoices: Vec<InvoiceView>) -> Value {
    json!({ "ok": true, "data": &invoices, "invoices": invoices })
}

pub(crate) fn billing_webhook_received_response() -> Value {
    json!({ "ok": true, "received": true })
}

pub(crate) fn stripe_webhook_payload(payload: &str) -> AppResult<Value> {
    serde_json::from_str(payload).map_err(|err| BillingStripeGatewayPolicy::invalid_webhook_json(err).into())
}

pub(crate) fn stripe_webhook_event(payload: &str) -> AppResult<StripeEvent> {
    stripe_event(stripe_webhook_payload(payload)?)
}

pub(crate) fn stripe_api_response_body<T: DeserializeOwned>(body: &str) -> AppResult<T> {
    serde_json::from_str(body).map_err(|err| BillingStripeGatewayPolicy::api_response_decode_failed(err).into())
}

/// Stripe's `error.type` and `error.message` from a failed API response body.
pub(crate) fn stripe_api_error(body: &str) -> StripeErrorBody {
    serde_json::from_str::<StripeErrorEnvelope>(body).map(|envelope| envelope.error).unwrap_or_default()
}

pub(crate) fn stripe_event(payload: Value) -> AppResult<StripeEvent> {
    serde_json::from_value(payload).map_err(|err| BillingStripeGatewayPolicy::invalid_webhook_event_shape(err).into())
}

pub(crate) fn stripe_subscription_object_from_value<T: DeserializeOwned>(value: Value) -> AppResult<T> {
    serde_json::from_value(value).map_err(|err| BillingStripeGatewayPolicy::invalid_subscription_object(err).into())
}

pub(crate) fn stripe_invoice_object_from_value<T: DeserializeOwned>(value: Value) -> AppResult<T> {
    serde_json::from_value(value).map_err(|err| BillingStripeGatewayPolicy::invalid_invoice_object(err).into())
}

#[derive(Debug, Deserialize)]
struct StripeErrorEnvelope {
    error: StripeErrorBody,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct StripeErrorBody {
    #[serde(rename = "type")]
    pub(crate) error_type: Option<String>,
    pub(crate) message: Option<String>,
}

/// Billing repository lookup and conflict policy.
pub(crate) struct BillingRepositoryPolicy;

impl BillingRepositoryPolicy {
    pub(crate) fn plan_not_found(id: Uuid) -> AppError {
        ErrorKind::NotFound(format!("billing plan {id}")).into()
    }

    pub(crate) fn plan_for_stripe_price_not_found(stripe_price_id: &str) -> AppError {
        ErrorKind::NotFound(format!("billing plan for Stripe price {stripe_price_id}")).into()
    }

    pub(crate) fn user_not_found(user_id: UserId) -> AppError {
        ErrorKind::NotFound(format!("user {user_id}")).into()
    }

    pub(crate) fn subscription_not_found(id: Uuid) -> AppError {
        ErrorKind::NotFound(format!("subscription {id}")).into()
    }
}

/// Billing cycle policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BillingCycle {
    Monthly,
    Yearly,
}

impl BillingCycle {
    pub(crate) fn parse(value: &str) -> AppResult<Self> {
        match value {
            "monthly" => Ok(Self::Monthly),
            "yearly" => Ok(Self::Yearly),
            other => Err(ErrorKind::Validation(format!("invalid billing_cycle '{other}'")).into()),
        }
    }
}

/// Redirect URL policy for Stripe checkout and portal flows.
pub(crate) struct BillingRedirectUrlPolicy;

impl BillingRedirectUrlPolicy {
    pub(crate) fn validate(value: &str, field: &str) -> AppResult<()> {
        let parsed = url::Url::parse(value)
            .map_err(|err| ErrorKind::Validation(format!("{field} must be an absolute URL: {err}")))?;
        match parsed.scheme() {
            "http" | "https" => Ok(()),
            scheme => Err(ErrorKind::Validation(format!("{field} must use http or https, got '{scheme}'")).into()),
        }
    }
}

/// Stripe Checkout coupon policy.
pub(crate) struct CheckoutCouponPolicy;

impl CheckoutCouponPolicy {
    pub(crate) fn ensure_not_pre_applied(coupon_code: Option<&str>) -> AppResult<()> {
        if coupon_code.map(|value| !value.trim().is_empty()).unwrap_or(false) {
            return Err(ErrorKind::Validation(
                "pre-applied coupon codes are not supported; enable promotion codes in Stripe Checkout".to_string(),
            )
            .into());
        }
        Ok(())
    }
}

/// Billing plan Stripe mapping policy.
pub(crate) struct BillingPlanPolicy;

impl BillingPlanPolicy {
    pub(crate) fn require_stripe_price_id(plan_name: &str, stripe_price_id: Option<&str>) -> AppResult<String> {
        stripe_price_id.map(str::trim).filter(|value| !value.is_empty()).map(str::to_string).ok_or_else(|| {
            ErrorKind::Validation(format!("billing plan '{plan_name}' is not mapped to a Stripe price")).into()
        })
    }
}

/// Stripe's documented `error.type` values (https://docs.stripe.com/api/errors);
/// anything else is logged as `other` so provider text never reaches the
/// unredacted `operation` field (#1323).
fn stripe_error_type_label(error_type: Option<&str>) -> &'static str {
    match error_type {
        Some("api_error") => "api_error",
        Some("card_error") => "card_error",
        Some("idempotency_error") => "idempotency_error",
        Some("invalid_request_error") => "invalid_request_error",
        Some(_) => "other",
        None => "unknown",
    }
}

/// One line of printable text, bounded, for a provider message shown as-is.
///
/// Control characters become spaces, Unicode bidirectional controls are
/// dropped, and any run of 12+ digits (optionally separated by spaces or
/// hyphens) is masked so a card number can never pass through. Reads at most
/// `STRIPE_MESSAGE_SCAN_MAX` characters and keeps at most `STRIPE_MESSAGE_INPUT_MAX`.
fn plain_text(message: &str) -> String {
    // Separator runs of any mix of spaces and hyphens ("1234 - 5678") count as one gap.
    static DIGIT_RUN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"[0-9](?:[ -]*[0-9]){11,}").expect("card-number mask regex must compile")
    });
    let is_bidi =
        |c: char| matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    // One pass with bounded output: whitespace and control runs collapse to one space
    // while copying, so neither "1234  5678" nor tab padding at a bound can leave a
    // digit run unmasked, and the copy never grows with the provider's message.
    let mut input = String::new();
    let mut kept = 0usize;
    let mut pending_space = false;
    let mut truncated = false;
    for (scanned, c) in message.chars().enumerate() {
        if scanned >= STRIPE_MESSAGE_SCAN_MAX {
            truncated = true;
            break;
        }
        if is_bidi(c) {
            continue;
        }
        if c.is_whitespace() || c.is_control() {
            pending_space = kept > 0;
            continue;
        }
        if kept + 1 + usize::from(pending_space) > STRIPE_MESSAGE_INPUT_MAX {
            truncated = true;
            break;
        }
        if pending_space {
            input.push(' ');
            kept += 1;
            pending_space = false;
        }
        input.push(c);
        kept += 1;
    }
    if truncated {
        // Cut at a bound: drop a digit run cut there so no partial number survives.
        let keep = input.trim_end_matches(|c: char| c.is_ascii_digit() || c == ' ' || c == '-').len();
        input.truncate(keep);
    }
    DIGIT_RUN.replace_all(&input, "[number removed]").into_owned()
}

/// Characters of a normalised Stripe message that are masked (bounds the regex work).
const STRIPE_MESSAGE_INPUT_MAX: usize = 4096;
/// Raw characters of a Stripe message that are read at all (bounds the scan).
const STRIPE_MESSAGE_SCAN_MAX: usize = 4 * STRIPE_MESSAGE_INPUT_MAX;

/// The longest client-facing Stripe message, including the error-type prefix
/// (`service unavailable: `) that `ErrorKind`'s Display adds when serialized.
const STRIPE_PUBLIC_MESSAGE_MAX: usize = 300;
/// Bound on the Stripe message text written to the warning log.
const STRIPE_LOGGED_MESSAGE_MAX: usize = 1000;

/// Stripe gateway and webhook error policy.
pub(crate) struct BillingStripeGatewayPolicy;

impl BillingStripeGatewayPolicy {
    pub(crate) fn not_configured() -> ErrorKind {
        ErrorKind::Unavailable(
            "Stripe billing is not configured; refusing to change local subscription state without Stripe confirmation"
                .to_string(),
        )
    }

    // Stripe and HTTP client error text is logged, never returned (#1323).
    pub(crate) fn api_request_failed(err: impl std::fmt::Display) -> ErrorKind {
        log_dependency_failure("stripe", "send request", err);
        ErrorKind::Unavailable("Stripe API request failed; try again in a few minutes".to_string())
    }

    pub(crate) fn api_response_read_failed(err: impl std::fmt::Display) -> ErrorKind {
        log_dependency_failure("stripe", "read response", err);
        ErrorKind::Unavailable("failed to read Stripe API response; try again in a few minutes".to_string())
    }

    pub(crate) fn api_response_decode_failed(err: impl std::fmt::Display) -> ErrorKind {
        log_dependency_failure("stripe", "decode response", err);
        ErrorKind::Unavailable("failed to decode Stripe API response; try again in a few minutes".to_string())
    }

    /// `message` is Stripe's own error text: logged, and returned only for
    /// `card_error`, which Stripe documents as safe to show the customer.
    pub(crate) fn api_error_from_status(status: u16, error_type: Option<&str>, message: String) -> ErrorKind {
        // One reduction (bounded input, bidi removed, digit runs masked) feeds both
        // the log and, for card errors, the client.
        let reduced = plain_text(&message);
        let logged: String = reduced.chars().take(STRIPE_LOGGED_MESSAGE_MAX).collect();
        log_dependency_failure("stripe", &format!("HTTP {status} {}", stripe_error_type_label(error_type)), logged);
        let is_card = error_type == Some("card_error");
        // The card text is capped so prefix + text stays within the public maximum.
        let public = |kind: fn(String) -> ErrorKind, fixed: &str| -> ErrorKind {
            let prefix = kind(String::new()).to_string().chars().count();
            let budget = STRIPE_PUBLIC_MESSAGE_MAX.saturating_sub(prefix);
            let card = is_card.then(|| reduced.chars().take(budget).collect::<String>()).filter(|m| !m.is_empty());
            kind(card.unwrap_or_else(|| fixed.to_string()))
        };
        match status {
            400 => public(
                ErrorKind::Validation,
                "Stripe rejected the billing request; check the plan and payment details, then try again",
            ),
            401 | 403 => ErrorKind::Unavailable("Stripe credentials rejected".to_string()),
            409 => public(
                ErrorKind::Conflict,
                "Stripe reported a conflicting billing change; refresh the billing page, then try again",
            ),
            429 | 500 | 502 | 503 | 504 => {
                public(ErrorKind::Unavailable, "Stripe API unavailable; try again in a few minutes")
            }
            _ => public(ErrorKind::Unavailable, &format!("Stripe API returned HTTP {status}")),
        }
    }

    pub(crate) fn missing_checkout_redirect_url() -> ErrorKind {
        ErrorKind::Unavailable("Stripe checkout session did not include a redirect URL".to_string())
    }

    pub(crate) fn invalid_webhook_json(err: impl std::fmt::Display) -> ErrorKind {
        ErrorKind::Validation(format!("invalid Stripe webhook JSON payload: {err}"))
    }

    pub(crate) fn invalid_webhook_event_shape(err: impl std::fmt::Display) -> ErrorKind {
        ErrorKind::Validation(format!("invalid Stripe webhook event shape: {err}"))
    }

    pub(crate) fn invalid_webhook_signature() -> ErrorKind {
        ErrorKind::Unauthorized
    }

    pub(crate) fn missing_webhook_signature() -> ErrorKind {
        ErrorKind::Unauthorized
    }

    pub(crate) fn hmac_init_failed(err: impl std::fmt::Display) -> ErrorKind {
        ErrorKind::Internal(anyhow::anyhow!("HMAC init failed: {err}"))
    }

    pub(crate) fn invalid_subscription_object(err: impl std::fmt::Display) -> ErrorKind {
        ErrorKind::Validation(format!("invalid Stripe subscription object: {err}"))
    }

    pub(crate) fn invalid_invoice_object(err: impl std::fmt::Display) -> ErrorKind {
        ErrorKind::Validation(format!("invalid Stripe invoice object: {err}"))
    }
}

/// Subscription lifecycle policy.
pub(crate) struct SubscriptionLifecyclePolicy;

impl SubscriptionLifecyclePolicy {
    pub(crate) fn missing_active_subscription() -> ErrorKind {
        ErrorKind::NotFound("no active subscription".to_string())
    }

    pub(crate) fn ensure_no_active_subscription(existing_subscription_id: Option<Uuid>) -> AppResult<()> {
        if let Some(subscription_id) = existing_subscription_id {
            return Err(ErrorKind::Conflict(format!(
                "organization already has an active subscription: {subscription_id}"
            ))
            .into());
        }
        Ok(())
    }

    pub(crate) fn require_stripe_subscription_id(value: Option<&str>) -> AppResult<&str> {
        value.map(str::trim).filter(|value| !value.is_empty()).ok_or_else(|| {
            ErrorKind::Unavailable("active subscription is missing Stripe subscription ID".to_string()).into()
        })
    }

    pub(crate) fn require_stripe_customer_id(value: Option<&str>) -> AppResult<&str> {
        value.map(str::trim).filter(|value| !value.is_empty()).ok_or_else(|| {
            ErrorKind::Unavailable("active subscription is missing Stripe customer ID".to_string()).into()
        })
    }
}

/// Billing usage limit policy.
pub(crate) struct BillingUsageLimitPolicy;

impl BillingUsageLimitPolicy {
    pub(crate) fn default_agent_limit() -> i64 {
        1
    }

    pub(crate) fn is_within_agent_limit(current_count: i64, max_agents: i64) -> bool {
        current_count < max_agents
    }
}

/// Subscription webhook organization reconciliation decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SubscriptionOrgResolution {
    Resolved(Uuid),
    MissingMetadata,
}

/// Subscription webhook plan reconciliation decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SubscriptionPlanResolution<'a> {
    Resolved(Uuid),
    LookupByStripePrice(&'a str),
    MissingMetadata,
}

/// Stripe invoice subscription lookup source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InvoiceSubscriptionLookup<'a> {
    StripeSubscriptionId(&'a str),
    StripeCustomerId(&'a str),
}

/// Ordered lookup plan for correlating a Stripe invoice to a local subscription.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InvoiceSubscriptionLookupPlan<'a> {
    primary: Option<InvoiceSubscriptionLookup<'a>>,
    fallback: Option<InvoiceSubscriptionLookup<'a>>,
}

impl<'a> InvoiceSubscriptionLookupPlan<'a> {
    pub(crate) fn primary(self) -> Option<InvoiceSubscriptionLookup<'a>> {
        self.primary
    }

    pub(crate) fn fallback(self) -> Option<InvoiceSubscriptionLookup<'a>> {
        self.fallback
    }
}

/// Stripe webhook reconciliation policy for subscription snapshots.
pub(crate) struct BillingWebhookReconciliationPolicy;

impl BillingWebhookReconciliationPolicy {
    pub(crate) fn resolve_org_id(
        metadata: &BTreeMap<String, String>,
        fallback_org_id: Option<Uuid>,
        existing_org_id: Option<Uuid>,
    ) -> SubscriptionOrgResolution {
        metadata_uuid(metadata, "org_id")
            .or(fallback_org_id)
            .or(existing_org_id)
            .map(SubscriptionOrgResolution::Resolved)
            .unwrap_or(SubscriptionOrgResolution::MissingMetadata)
    }

    pub(crate) fn resolve_plan_id<'a>(
        metadata: &BTreeMap<String, String>,
        fallback_plan_id: Option<Uuid>,
        price_id: Option<&'a str>,
        existing_plan_id: Option<Uuid>,
    ) -> SubscriptionPlanResolution<'a> {
        if let Some(plan_id) = metadata_uuid(metadata, "plan_id").or(fallback_plan_id) {
            return SubscriptionPlanResolution::Resolved(plan_id);
        }

        if let Some(price_id) = price_id {
            return SubscriptionPlanResolution::LookupByStripePrice(price_id);
        }

        existing_plan_id
            .map(SubscriptionPlanResolution::Resolved)
            .unwrap_or(SubscriptionPlanResolution::MissingMetadata)
    }

    pub(crate) fn missing_org_metadata_error() -> ErrorKind {
        ErrorKind::Validation("Stripe subscription event is missing Wisdoverse Forge org_id metadata".to_string())
    }

    pub(crate) fn missing_plan_metadata_error() -> ErrorKind {
        ErrorKind::Validation("Stripe subscription event is missing Wisdoverse Forge plan metadata".to_string())
    }

    pub(crate) fn invoice_subscription_lookup_plan<'a>(
        subscription_id: Option<&'a str>,
        customer_id: Option<&'a str>,
    ) -> InvoiceSubscriptionLookupPlan<'a> {
        InvoiceSubscriptionLookupPlan {
            primary: subscription_id.map(InvoiceSubscriptionLookup::StripeSubscriptionId),
            fallback: customer_id.map(InvoiceSubscriptionLookup::StripeCustomerId),
        }
    }

    pub(crate) fn missing_invoice_subscription_error() -> ErrorKind {
        ErrorKind::Validation("Stripe invoice event does not match a Wisdoverse Forge subscription".to_string())
    }
}

fn metadata_uuid(metadata: &BTreeMap<String, String>, key: &str) -> Option<Uuid> {
    metadata.get(key).and_then(|value| Uuid::parse_str(value).ok())
}

/// Direct subscription PaymentMethod policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PaymentMethodId<'a> {
    value: &'a str,
}

impl<'a> PaymentMethodId<'a> {
    pub(crate) fn parse(value: Option<&'a str>) -> AppResult<Self> {
        let value = value
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| ErrorKind::Validation("payment_method_id is required for direct subscribe".to_string()))?;
        Ok(Self { value })
    }

    pub(crate) fn value(self) -> &'a str {
        self.value
    }
}

/// Billing invoice list pagination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InvoiceListPage {
    limit: i64,
    offset: i64,
}

impl InvoiceListPage {
    pub(crate) fn new(limit: i64, offset: i64) -> Self {
        Self { limit: limit.clamp(1, 100), offset: offset.max(0) }
    }

    pub(crate) fn limit(self) -> i64 {
        self.limit
    }

    pub(crate) fn offset(self) -> i64 {
        self.offset
    }
}

/// Subscription status policy.
pub(crate) struct SubscriptionStatusPolicy;

impl SubscriptionStatusPolicy {
    pub(crate) fn validate(status: &str) -> AppResult<()> {
        if VALID_STATUSES.contains(&status) {
            Ok(())
        } else {
            Err(ErrorKind::Validation(format!(
                "invalid subscription status '{}', expected one of: {:?}",
                status, VALID_STATUSES
            ))
            .into())
        }
    }

    #[cfg(test)]
    fn valid_statuses() -> &'static [&'static str] {
        VALID_STATUSES
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn billing_cycle_accepts_monthly_and_yearly() {
        assert!(BillingCycle::parse("monthly").is_ok());
        assert!(BillingCycle::parse("yearly").is_ok());
        assert!(BillingCycle::parse("weekly").is_err());
    }

    #[test]
    fn redirect_url_requires_absolute_http_or_https() {
        assert!(BillingRedirectUrlPolicy::validate("https://example.com/success", "success_url").is_ok());
        assert!(BillingRedirectUrlPolicy::validate("http://example.com/success", "success_url").is_ok());
        assert!(BillingRedirectUrlPolicy::validate("/success", "success_url").is_err());
        assert!(BillingRedirectUrlPolicy::validate("ftp://example.com/success", "success_url").is_err());
    }

    #[test]
    fn checkout_coupon_policy_rejects_pre_applied_coupon_codes() {
        assert!(CheckoutCouponPolicy::ensure_not_pre_applied(None).is_ok());
        assert!(CheckoutCouponPolicy::ensure_not_pre_applied(Some("   ")).is_ok());
        assert!(CheckoutCouponPolicy::ensure_not_pre_applied(Some("PROMO")).is_err());
    }

    #[test]
    fn billing_plan_policy_requires_mapped_stripe_price() {
        assert_eq!(BillingPlanPolicy::require_stripe_price_id("Team", Some(" price_123 ")).unwrap(), "price_123");
        assert!(BillingPlanPolicy::require_stripe_price_id("Team", None).is_err());
        assert!(BillingPlanPolicy::require_stripe_price_id("Team", Some("   ")).is_err());
    }

    #[test]
    fn billing_repository_policy_owns_lookup_errors() {
        let id = Uuid::new_v4();
        let user_id = UserId::new();

        assert!(matches!(
            BillingRepositoryPolicy::plan_not_found(id).kind,
            ErrorKind::NotFound(message) if message == format!("billing plan {id}")
        ));
        assert!(matches!(
            BillingRepositoryPolicy::plan_for_stripe_price_not_found("price_123").kind,
            ErrorKind::NotFound(message) if message == "billing plan for Stripe price price_123"
        ));
        assert!(matches!(
            BillingRepositoryPolicy::user_not_found(user_id).kind,
            ErrorKind::NotFound(message) if message == format!("user {user_id}")
        ));
        assert!(matches!(
            BillingRepositoryPolicy::subscription_not_found(id).kind,
            ErrorKind::NotFound(message) if message == format!("subscription {id}")
        ));
    }

    #[test]
    fn billing_stripe_gateway_policy_owns_external_error_contracts() {
        assert!(
            format!("{}", BillingStripeGatewayPolicy::not_configured()).contains("Stripe billing is not configured")
        );
        assert!(
            format!("{}", BillingStripeGatewayPolicy::api_request_failed("network"))
                .contains("Stripe API request failed")
        );
        assert!(format!("{}", BillingStripeGatewayPolicy::api_response_read_failed("io")).contains("failed to read"));
        assert!(
            format!("{}", BillingStripeGatewayPolicy::api_response_decode_failed("json")).contains("failed to decode")
        );
        assert!(format!("{}", BillingStripeGatewayPolicy::missing_checkout_redirect_url()).contains("redirect URL"));
        assert!(format!("{}", BillingStripeGatewayPolicy::invalid_webhook_json("bad")).contains("webhook JSON"));
        assert!(format!("{}", BillingStripeGatewayPolicy::invalid_webhook_event_shape("bad")).contains("event shape"));
        assert!(matches!(BillingStripeGatewayPolicy::invalid_webhook_signature(), ErrorKind::Unauthorized));
        assert!(matches!(BillingStripeGatewayPolicy::missing_webhook_signature(), ErrorKind::Unauthorized));
        assert!(format!("{}", BillingStripeGatewayPolicy::hmac_init_failed("bad")).contains("HMAC init failed"));
        assert!(
            format!("{}", BillingStripeGatewayPolicy::invalid_subscription_object("bad"))
                .contains("subscription object")
        );
        assert!(format!("{}", BillingStripeGatewayPolicy::invalid_invoice_object("bad")).contains("invoice object"));

        assert!(matches!(
            BillingStripeGatewayPolicy::api_error_from_status(400, None, "bad".into()),
            ErrorKind::Validation(_)
        ));
        assert!(matches!(
            BillingStripeGatewayPolicy::api_error_from_status(403, None, "nope".into()),
            ErrorKind::Unavailable(_)
        ));
        assert!(matches!(
            BillingStripeGatewayPolicy::api_error_from_status(409, None, "conflict".into()),
            ErrorKind::Conflict(_)
        ));
        assert!(
            format!("{}", BillingStripeGatewayPolicy::api_error_from_status(503, None, "down".into()))
                .contains("unavailable")
        );
    }

    #[test]
    fn stripe_errors_stay_out_of_client_messages() {
        use crate::domain::dependency_error::test_support::dependency_error_with_secret;
        let (stripe_error, host, secret) = dependency_error_with_secret();

        type Helper = fn(&str) -> ErrorKind;
        let cases: [(&str, Helper); 6] = [
            ("request", |e| BillingStripeGatewayPolicy::api_request_failed(e)),
            ("read", |e| BillingStripeGatewayPolicy::api_response_read_failed(e)),
            ("decode", |e| BillingStripeGatewayPolicy::api_response_decode_failed(e)),
            ("status 400", |e| {
                BillingStripeGatewayPolicy::api_error_from_status(400, Some("api_error"), e.to_string())
            }),
            ("status 409", |e| {
                BillingStripeGatewayPolicy::api_error_from_status(409, Some("api_error"), e.to_string())
            }),
            ("status 503", |e| BillingStripeGatewayPolicy::api_error_from_status(503, None, e.to_string())),
        ];
        for (label, helper) in cases {
            let kind = helper(&stripe_error);
            let body = AppError::from(kind).to_string();
            assert!(!body.contains(host), "{label}: client message must not carry the Stripe error (host marker)");
            assert!(!body.contains(&secret), "{label}: client message must not carry the secret marker");
        }
    }

    #[tokio::test]
    async fn prop_error_classification_non_card_dependency_response() {
        use axum::{body::to_bytes, http::StatusCode, response::IntoResponse};

        let unavailable = (
            StatusCode::SERVICE_UNAVAILABLE,
            "SERVICE_UNAVAILABLE",
            "service unavailable: Stripe API unavailable; try again in a few minutes",
        );
        let cases = [
            (
                400,
                (
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "validation error: Stripe rejected the billing request; check the plan and payment details, then try again",
                ),
            ),
            (
                409,
                (
                    StatusCode::CONFLICT,
                    "CONFLICT",
                    "conflict: Stripe reported a conflicting billing change; refresh the billing page, then try again",
                ),
            ),
            (429, unavailable),
            (500, unavailable),
            (502, unavailable),
            (503, unavailable),
            (504, unavailable),
        ];
        for (upstream_status, (status, code, message)) in cases {
            for description in ["busy", "please retry", ""] {
                let upstream = serde_json::json!({"error": {"type": "api_error", "message": description}});
                let parsed = stripe_api_error(&upstream.to_string());
                assert_eq!(parsed.error_type.as_deref(), Some("api_error"));
                assert_eq!(parsed.message.as_deref(), Some(description));
                let error = BillingStripeGatewayPolicy::api_error_from_status(
                    upstream_status,
                    parsed.error_type.as_deref(),
                    parsed.message.unwrap(),
                );
                let response = AppError::from(error).into_response();
                assert_eq!(response.status(), status, "Stripe HTTP {upstream_status}");
                let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
                let envelope: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(
                    envelope,
                    serde_json::json!({"ok": false, "error": {"code": code, "message": message}}),
                    "Stripe HTTP {upstream_status}, description {description:?}"
                );
            }
        }
    }

    #[test]
    fn stripe_gateway_payload_helpers_own_json_decoding_contract() {
        let payload = stripe_webhook_payload(r#"{"type":"customer.subscription.updated","data":{"object":{}}}"#)
            .expect("webhook payload");
        assert_eq!(payload["type"], "customer.subscription.updated");
        assert!(format!("{}", stripe_webhook_payload("not-json").unwrap_err().kind).contains("webhook JSON"));

        #[derive(Debug, Deserialize, PartialEq, Eq)]
        struct TestStripeResponse {
            id: String,
        }

        let response: TestStripeResponse = stripe_api_response_body(r#"{"id":"sub_123"}"#).expect("api response");
        assert_eq!(response, TestStripeResponse { id: "sub_123".to_string() });
        assert!(
            format!("{}", stripe_api_response_body::<TestStripeResponse>("not-json").unwrap_err().kind)
                .contains("failed to decode Stripe API response")
        );
        let card = stripe_api_error(r#"{"error":{"type":"card_error","message":"card declined"}}"#);
        assert_eq!(card.error_type.as_deref(), Some("card_error"));
        assert_eq!(card.message.as_deref(), Some("card declined"));
        let unparsed = stripe_api_error("not-json");
        assert!(unparsed.error_type.is_none() && unparsed.message.is_none());
    }

    #[test]
    fn stripe_card_text_fits_the_public_limit_with_its_prefix() {
        let long = "Your card was declined. ".repeat(40);
        for status in [400, 402, 409, 503] {
            let kind = BillingStripeGatewayPolicy::api_error_from_status(status, Some("card_error"), long.clone());
            let serialized = AppError::from(kind).to_string();
            assert!(
                serialized.chars().count() <= 300,
                "serialized card message (with prefix) must be at most 300 chars"
            );
            assert!(serialized.contains("Your card was declined."), "card text still passes through");
        }
    }

    #[test]
    fn stripe_card_text_drops_bidi_controls_and_masks_card_numbers() {
        let digits = "1234 5678 9012 3456";
        let raw = format!("Your card \u{202E}ending{} {digits} was declined", '\u{2066}');
        let kind = BillingStripeGatewayPolicy::api_error_from_status(402, Some("card_error"), raw);
        let shown = AppError::from(kind).to_string();
        assert!(!shown.contains('\u{202E}') && !shown.contains('\u{2066}'), "bidi controls must be dropped");
        assert!(!shown.contains(digits), "a 12+ digit run must be masked (card-number marker)");
        assert!(!shown.contains("9012"), "no digit group of the masked run survives");
        assert!(shown.contains("was declined"), "surrounding text remains");

        let double_spaced = "1234  5678  9012  3456";
        let kind = BillingStripeGatewayPolicy::api_error_from_status(
            402,
            Some("card_error"),
            format!("card {double_spaced} expired"),
        );
        let shown = AppError::from(kind).to_string();
        assert!(!shown.contains("9012"), "double-spaced digit groups are masked after normalisation");
        assert!(!shown.contains("1234 5678"), "no collapsed card-number prefix survives");
        assert_eq!(plain_text(&format!("card {double_spaced}")), "card [number removed]", "log text is reduced too");

        for separated in ["1234 - 5678 - 9012 - 3456", "1234 -- 5678 - - 9012 3456", "1234-  -5678 9012-3456"] {
            let kind = BillingStripeGatewayPolicy::api_error_from_status(
                402,
                Some("card_error"),
                format!("card {separated} declined"),
            );
            let shown = AppError::from(kind).to_string();
            assert!(!shown.contains("9012"), "separator runs between digit groups are masked (client)");
            assert!(shown.contains("declined"), "surrounding text remains (client)");
            let logged = plain_text(&format!("card {separated} declined"));
            assert!(!logged.contains("9012"), "separator runs between digit groups are masked (log)");
            assert_eq!(logged, "card [number removed] declined", "the logged text is the same reduction");
        }

        let cut = format!("{}1234 5678 9012 3456", "x".repeat(STRIPE_MESSAGE_INPUT_MAX - 8));
        assert!(!plain_text(&cut).contains("1234"), "a digit run cut at the input bound does not survive");

        // Padding longer than the scan budget: the read stops inside the number's lead-in.
        let padded = format!("card 1234 5678{}9012 3456", " ".repeat(STRIPE_MESSAGE_SCAN_MAX));
        assert_eq!(plain_text(&padded), "card", "a digit run cut by the scan budget does not survive");

        // The raw first 4096 characters end, after tab/space padding, in the first
        // eight digits of a 16-digit number; normalising first keeps them masked.
        for (pad, gap) in [("\t \t", "\t"), (" \t\t ", " \t"), ("\t\t", "\t \t")] {
            let head = "1234 5678";
            let filler = STRIPE_MESSAGE_INPUT_MAX - pad.chars().count() - head.len() - gap.chars().count();
            let raw = format!("{}{pad}{head}{gap}9012 3456 declined", "x".repeat(filler));
            assert!(raw.chars().take(STRIPE_MESSAGE_INPUT_MAX).collect::<String>().ends_with(&format!("{head}{gap}")));
            let logged = plain_text(&raw);
            let kind = BillingStripeGatewayPolicy::api_error_from_status(402, Some("card_error"), raw);
            let shown = AppError::from(kind).to_string();
            for (label, text) in [("log", &logged), ("client", &shown)] {
                assert!(!text.chars().any(|c| c.is_ascii_digit()), "no card digit survives the padded cut ({label})");
            }
        }

        let hyphenated = "1234-5678-9012-3456";
        let kind = BillingStripeGatewayPolicy::api_error_from_status(
            402,
            Some("card_error"),
            format!("card {hyphenated} expired"),
        );
        assert!(!AppError::from(kind).to_string().contains("9012"), "hyphen-separated digit runs are masked too");

        let short = BillingStripeGatewayPolicy::api_error_from_status(
            402,
            Some("card_error"),
            "Card ending 4242 was declined".into(),
        );
        assert!(AppError::from(short).to_string().contains("4242"), "a short digit group (last four) is kept");
    }

    #[test]
    fn stripe_error_type_is_allowlisted_before_logging() {
        assert_eq!(stripe_error_type_label(Some("card_error")), "card_error");
        assert_eq!(stripe_error_type_label(Some("invalid_request_error")), "invalid_request_error");
        assert_eq!(stripe_error_type_label(Some("sk_live_not_a_type")), "other", "unknown types are not echoed");
        assert_eq!(stripe_error_type_label(None), "unknown");
    }

    #[test]
    fn stripe_card_error_text_passes_through_and_other_types_stay_hidden() {
        let card = BillingStripeGatewayPolicy::api_error_from_status(
            402,
            Some("card_error"),
            "Your card was declined.\n".to_string(),
        );
        assert!(matches!(card, ErrorKind::Unavailable(_)), "402 keeps its existing status mapping");
        assert_eq!(AppError::from(card).to_string(), "service unavailable: Your card was declined.");

        let card_400 =
            BillingStripeGatewayPolicy::api_error_from_status(400, Some("card_error"), "Your card has expired.".into());
        assert!(matches!(card_400, ErrorKind::Validation(ref m) if m == "Your card has expired."));

        let marker = uuid::Uuid::new_v4().simple().to_string();
        for status in [400, 402, 409, 503] {
            let hidden = BillingStripeGatewayPolicy::api_error_from_status(
                status,
                Some("api_error"),
                format!("No such price: price_{marker}"),
            );
            assert!(
                !AppError::from(hidden).to_string().contains(&marker),
                "an api_error message must stay hidden (marker) at every status"
            );
        }
    }

    #[test]
    fn stripe_gateway_object_helpers_own_webhook_object_decoding_contract() {
        let event = stripe_event(
            serde_json::json!({"type":"invoice.updated","data":{"object":{"id":"in_123","status":"paid"}}}),
        )
        .expect("event");
        assert_eq!(event.event_type, "invoice.updated");
        assert_eq!(event.data.object["id"], "in_123");

        #[derive(Debug, Deserialize, PartialEq, Eq)]
        struct TestSubscriptionObject {
            id: String,
        }

        let subscription: TestSubscriptionObject =
            stripe_subscription_object_from_value(serde_json::json!({"id":"sub_123"})).expect("subscription object");
        assert_eq!(subscription, TestSubscriptionObject { id: "sub_123".to_string() });

        assert!(format!("{}", stripe_event(serde_json::json!({"data":{}})).unwrap_err().kind).contains("event shape"));
        assert!(
            format!(
                "{}",
                stripe_subscription_object_from_value::<TestSubscriptionObject>(serde_json::json!({}))
                    .unwrap_err()
                    .kind
            )
            .contains("subscription object")
        );
        assert!(
            format!(
                "{}",
                stripe_invoice_object_from_value::<TestSubscriptionObject>(serde_json::json!({})).unwrap_err().kind
            )
            .contains("invoice object")
        );
    }

    #[test]
    fn subscription_lifecycle_policy_requires_single_active_subscription_and_stripe_ids() {
        let subscription_id = Uuid::parse_str("11111111-1111-4111-8111-111111111111").unwrap();

        assert!(
            format!("{}", SubscriptionLifecyclePolicy::missing_active_subscription())
                .contains("no active subscription")
        );
        assert!(SubscriptionLifecyclePolicy::ensure_no_active_subscription(None).is_ok());
        assert!(SubscriptionLifecyclePolicy::ensure_no_active_subscription(Some(subscription_id)).is_err());
        assert_eq!(SubscriptionLifecyclePolicy::require_stripe_subscription_id(Some(" sub_123 ")).unwrap(), "sub_123");
        assert_eq!(SubscriptionLifecyclePolicy::require_stripe_customer_id(Some(" cus_123 ")).unwrap(), "cus_123");
        assert!(SubscriptionLifecyclePolicy::require_stripe_subscription_id(None).is_err());
        assert!(SubscriptionLifecyclePolicy::require_stripe_subscription_id(Some("")).is_err());
        assert!(SubscriptionLifecyclePolicy::require_stripe_customer_id(None).is_err());
        assert!(SubscriptionLifecyclePolicy::require_stripe_customer_id(Some("   ")).is_err());
    }

    #[test]
    fn billing_usage_limit_policy_uses_strict_agent_limit() {
        assert_eq!(BillingUsageLimitPolicy::default_agent_limit(), 1);
        assert!(BillingUsageLimitPolicy::is_within_agent_limit(0, 1));
        assert!(!BillingUsageLimitPolicy::is_within_agent_limit(1, 1));
        assert!(!BillingUsageLimitPolicy::is_within_agent_limit(2, 2));
    }

    #[test]
    fn webhook_reconciliation_resolves_subscription_org() {
        let metadata_org_id = Uuid::parse_str("11111111-1111-4111-8111-111111111111").unwrap();
        let fallback_org_id = Uuid::parse_str("22222222-2222-4222-8222-222222222222").unwrap();
        let existing_org_id = Uuid::parse_str("33333333-3333-4333-8333-333333333333").unwrap();
        let mut metadata = BTreeMap::new();
        metadata.insert("org_id".to_string(), metadata_org_id.to_string());

        assert_eq!(
            BillingWebhookReconciliationPolicy::resolve_org_id(&metadata, Some(fallback_org_id), Some(existing_org_id),),
            SubscriptionOrgResolution::Resolved(metadata_org_id)
        );

        metadata.clear();
        assert_eq!(
            BillingWebhookReconciliationPolicy::resolve_org_id(&metadata, Some(fallback_org_id), Some(existing_org_id),),
            SubscriptionOrgResolution::Resolved(fallback_org_id)
        );
        assert_eq!(
            BillingWebhookReconciliationPolicy::resolve_org_id(&metadata, None, Some(existing_org_id)),
            SubscriptionOrgResolution::Resolved(existing_org_id)
        );
        assert_eq!(
            BillingWebhookReconciliationPolicy::resolve_org_id(&metadata, None, None),
            SubscriptionOrgResolution::MissingMetadata
        );
    }

    #[test]
    fn webhook_reconciliation_resolves_subscription_plan() {
        let metadata_plan_id = Uuid::parse_str("11111111-1111-4111-8111-111111111111").unwrap();
        let fallback_plan_id = Uuid::parse_str("22222222-2222-4222-8222-222222222222").unwrap();
        let existing_plan_id = Uuid::parse_str("33333333-3333-4333-8333-333333333333").unwrap();
        let mut metadata = BTreeMap::new();
        metadata.insert("plan_id".to_string(), metadata_plan_id.to_string());

        assert_eq!(
            BillingWebhookReconciliationPolicy::resolve_plan_id(
                &metadata,
                Some(fallback_plan_id),
                Some("price_123"),
                Some(existing_plan_id),
            ),
            SubscriptionPlanResolution::Resolved(metadata_plan_id)
        );

        metadata.clear();
        assert_eq!(
            BillingWebhookReconciliationPolicy::resolve_plan_id(
                &metadata,
                Some(fallback_plan_id),
                Some("price_123"),
                Some(existing_plan_id),
            ),
            SubscriptionPlanResolution::Resolved(fallback_plan_id)
        );
        assert_eq!(
            BillingWebhookReconciliationPolicy::resolve_plan_id(
                &metadata,
                None,
                Some("price_123"),
                Some(existing_plan_id),
            ),
            SubscriptionPlanResolution::LookupByStripePrice("price_123")
        );
        assert_eq!(
            BillingWebhookReconciliationPolicy::resolve_plan_id(&metadata, None, None, Some(existing_plan_id)),
            SubscriptionPlanResolution::Resolved(existing_plan_id)
        );
        assert_eq!(
            BillingWebhookReconciliationPolicy::resolve_plan_id(&metadata, None, None, None),
            SubscriptionPlanResolution::MissingMetadata
        );
    }

    #[test]
    fn webhook_reconciliation_builds_invoice_subscription_lookup_plan() {
        let plan =
            BillingWebhookReconciliationPolicy::invoice_subscription_lookup_plan(Some(" sub_123 "), Some(" cus_123 "));
        assert_eq!(plan.primary(), Some(InvoiceSubscriptionLookup::StripeSubscriptionId(" sub_123 ")));
        assert_eq!(plan.fallback(), Some(InvoiceSubscriptionLookup::StripeCustomerId(" cus_123 ")));

        let customer_only = BillingWebhookReconciliationPolicy::invoice_subscription_lookup_plan(None, Some("cus_123"));
        assert_eq!(customer_only.primary(), None);
        assert_eq!(customer_only.fallback(), Some(InvoiceSubscriptionLookup::StripeCustomerId("cus_123")));

        let empty = BillingWebhookReconciliationPolicy::invoice_subscription_lookup_plan(None, None);
        assert_eq!(empty.primary(), None);
        assert_eq!(empty.fallback(), None);
    }

    #[test]
    fn payment_method_id_trims_and_requires_value() {
        assert_eq!(PaymentMethodId::parse(Some(" pm_123 ")).unwrap().value(), "pm_123");
        assert!(PaymentMethodId::parse(None).is_err());
        assert!(PaymentMethodId::parse(Some("")).is_err());
        assert!(PaymentMethodId::parse(Some("   ")).is_err());
    }

    #[test]
    fn invoice_list_page_clamps_bounds() {
        let low = InvoiceListPage::new(0, -10);
        assert_eq!(low.limit(), 1);
        assert_eq!(low.offset(), 0);

        let high = InvoiceListPage::new(500, 10);
        assert_eq!(high.limit(), 100);
        assert_eq!(high.offset(), 10);
    }

    #[test]
    fn subscription_status_policy_accepts_valid_statuses() {
        assert!(SubscriptionStatusPolicy::validate("active").is_ok());
        assert!(SubscriptionStatusPolicy::validate("past_due").is_ok());
        assert!(SubscriptionStatusPolicy::validate("canceled").is_ok());
        assert!(SubscriptionStatusPolicy::validate("trialing").is_ok());
        assert!(SubscriptionStatusPolicy::validate("expired").is_err());
        assert!(SubscriptionStatusPolicy::validate("").is_err());
        assert!(SubscriptionStatusPolicy::validate("ACTIVE").is_err());
    }

    #[test]
    fn valid_statuses_list_is_complete() {
        let statuses = SubscriptionStatusPolicy::valid_statuses();

        assert_eq!(statuses.len(), 8);
        assert!(statuses.contains(&"active"));
        assert!(statuses.contains(&"past_due"));
        assert!(statuses.contains(&"canceled"));
        assert!(statuses.contains(&"trialing"));
        assert!(statuses.contains(&"unpaid"));
        assert!(statuses.contains(&"incomplete"));
        assert!(statuses.contains(&"incomplete_expired"));
        assert!(statuses.contains(&"paused"));
    }
}

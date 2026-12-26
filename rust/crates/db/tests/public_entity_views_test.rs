use agentforge_core::{OrgId, UserId};
use agentforge_db::entities::{BillingPlan, Invoice, TeamInvite};
use chrono::{DateTime, Utc};
use serde_json::{json, to_value};
use uuid::Uuid;

#[test]
fn prop_contract_drift_public_invite_plan_invoice_views() {
    let created = DateTime::parse_from_rfc3339("2026-01-02T03:04:05Z").unwrap().with_timezone(&Utc);
    let later = DateTime::parse_from_rfc3339("2026-01-09T03:04:05Z").unwrap().with_timezone(&Utc);

    for (sample, accepted, role, plan_name, limits, features, amount, currency, status) in [
        (1, false, "member", "Starter", (3, 1_000, 256), json!({"reports": false}), 0, "usd", "open"),
        (
            2,
            true,
            "admin",
            "Studio",
            (12, 35_000, 4_096),
            json!({"reports": true, "exports": ["csv"]}),
            2499,
            "eur",
            "paid",
        ),
    ] {
        let id = Uuid::from_u128(sample);
        let org_id = OrgId::from(Uuid::from_u128(sample + 10));
        let team_id = Uuid::from_u128(sample + 20);
        let user_id = UserId::from(Uuid::from_u128(sample + 30));
        let subscription_id = accepted.then(|| Uuid::from_u128(sample + 40));
        let email = format!("invite-{sample}@example.com");

        let invite = TeamInvite {
            id,
            organization_id: org_id,
            team_id,
            email: email.clone(),
            role: role.into(),
            token_hash: String::new(),
            created_by: user_id,
            created_at: created,
            expires_at: later,
            accepted_at: accepted.then_some(later),
        };
        assert_eq!(
            to_value(invite).unwrap(),
            json!({
                "id": id, "organization_id": org_id, "team_id": team_id, "email": email,
                "role": role, "created_by": user_id, "created_at": "2026-01-02T03:04:05Z",
                "expires_at": "2026-01-09T03:04:05Z",
                "accepted_at": accepted.then_some("2026-01-09T03:04:05Z"),
            }),
            "team invite sample {sample}"
        );

        let (max_agents, max_events_per_day, max_storage_mb) = limits;
        let plan = BillingPlan {
            id,
            name: plan_name.into(),
            stripe_price_id: accepted.then(String::new),
            max_agents,
            max_events_per_day,
            max_storage_mb,
            features: features.clone(),
            created_at: created,
            updated_at: later,
        };
        assert_eq!(
            to_value(plan).unwrap(),
            json!({
                "id": id, "name": plan_name, "max_agents": max_agents,
                "max_events_per_day": max_events_per_day, "max_storage_mb": max_storage_mb,
                "features": features, "created_at": "2026-01-02T03:04:05Z", "updated_at": "2026-01-09T03:04:05Z",
            }),
            "billing plan sample {sample}"
        );

        let invoice = Invoice {
            id,
            organization_id: org_id,
            subscription_id,
            stripe_invoice_id: accepted.then(String::new),
            amount_cents: amount,
            currency: currency.into(),
            status: status.into(),
            paid_at: accepted.then_some(later),
            created_at: created,
        };
        assert_eq!(
            to_value(invoice).unwrap(),
            json!({
                "id": id, "organization_id": org_id, "subscription_id": subscription_id, "amount_cents": amount,
                "currency": currency, "status": status, "paid_at": accepted.then_some("2026-01-09T03:04:05Z"),
                "created_at": "2026-01-02T03:04:05Z",
            }),
            "invoice sample {sample}"
        );
    }
}

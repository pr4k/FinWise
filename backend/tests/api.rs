use axum::{
    Router,
    body::Body,
    http::{HeaderMap, Request, StatusCode},
};
use chrono::{Datelike, Utc};
use finwise_api::{AppState, connect, router};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::path::Path;
use tower::ServiceExt;

async fn set_family_controls(owner: &Client, enabled: bool) -> Value {
    let household=owner.call("GET","settings/household",json!({}),None,None).await.1;
    let saved=owner.call("PATCH","settings/household",json!({"family_member_controls":enabled}),None,household["revision"].as_i64()).await;
    assert_eq!(saved.0,StatusCode::OK,"{}",saved.1);
    saved.1
}

#[tokio::test]
async fn family_controls_delegate_accounts_cards_and_investments_and_revoke_immediately() {
    let (owner, _) = setup().await;
    let (member, _) = partner(&owner).await;
    let household=owner.call("GET","settings/household",json!({}),None,None).await.1;
    let denied=member.call("PATCH","settings/household",json!({"family_member_controls":true}),None,household["revision"].as_i64()).await;
    assert_eq!(denied.0,StatusCode::FORBIDDEN);
    let invalid=owner.call("PATCH","settings/household",json!({"family_member_controls":"true"}),None,household["revision"].as_i64()).await;
    assert_eq!(invalid.0,StatusCode::BAD_REQUEST);
    for (creator, editor) in [(&member, &owner), (&owner, &member)] {
        let card=creator.create("accounts",json!({"name":"Family card","subtype":"credit_card","currency":"INR","visibility":"shared"})).await;
        let bank=creator.create("accounts",json!({"name":"Family bank","subtype":"bank","currency":"INR","visibility":"shared"})).await;
        let holding=creator.create("investments",json!({"name":"Family fund","type":"investment","currency":"INR","visibility":"shared","folio":"FOLIO-123","sip":{"amount":"100.00","day":4,"start_month":"2026-11","status":"active"}})).await;
        let private=creator.create("investments",json!({"name":"Private fund","type":"investment","currency":"INR","visibility":"private"})).await;
        let path=format!("accounts/{}",card["id"].as_str().unwrap());
        let fund_path=format!("investments/{}",holding["id"].as_str().unwrap());
        let due=json!({"card_due":{"amount":"2500.00","due_date":"2026-11-20"}});
        assert_eq!(editor.call("PATCH",&path,due.clone(),None,Some(1)).await.0,StatusCode::FORBIDDEN);
        assert_eq!(editor.call("GET",&path,json!({}),None,None).await.0,StatusCode::OK);
        assert_ne!(editor.call("PATCH",&fund_path,json!({"name":"Changed"}),None,Some(1)).await.0,StatusCode::OK);
        set_family_controls(&owner,true).await;
        let saved=editor.call("PATCH",&path,due.clone(),None,Some(1)).await;
        assert_eq!(saved.0,StatusCode::OK,"{}",saved.1);
        assert_eq!(saved.1["owner_id"],card["owner_id"]);
        assert_eq!(saved.1["card_due"]["amount"],"2500.00");
        assert_eq!(editor.call("PATCH",&path,due.clone(),None,Some(1)).await.0,StatusCode::CONFLICT);
        let payment=editor.call("POST","transactions",json!({"event_type":"transfer","currency":"INR","amount":"500.00","effective_date":"2026-11-04","description":"Family card payment","movements":[{"account_id":bank["id"],"amount":"-500.00"},{"account_id":card["id"],"amount":"500.00"}],"allocations":[]}),Some("family-card-payment"),None).await;
        assert_eq!(payment.0,StatusCode::CREATED,"{}",payment.1);
        assert_eq!(payment.1["entered_by"],editor.call("GET","me",json!({}),None,None).await.1["user"]["id"]);
        let invested=editor.call("POST",&format!("{fund_path}/sip/2026-11/process"),json!({"account_id":bank["id"],"transaction_date":"2026-11-04"}),Some("family-sip"),Some(1)).await;
        assert_eq!(invested.0,StatusCode::OK,"{}",invested.1);
        assert_eq!(invested.1["owner_id"],holding["owner_id"]);
        assert_eq!(invested.1["folio"],"FOLIO-123");
        assert_eq!(editor.call("PATCH",&format!("investments/{}",private["id"].as_str().unwrap()),json!({"name":"No access"}),None,Some(1)).await.0,StatusCode::NOT_FOUND);
        set_family_controls(&owner,false).await;
        assert_eq!(editor.call("PATCH",&path,due.clone(),None,saved.1["revision"].as_i64()).await.0,StatusCode::FORBIDDEN);
        let addition=editor.call("POST",&format!("{fund_path}/contributions"),json!({"amount":"50.00","account_id":bank["id"],"transaction_date":"2026-11-04"}),Some("disabled-addition"),invested.1["revision"].as_i64()).await;
        assert_ne!(addition.0,StatusCode::OK);
        let blocked_payment=editor.call("POST","transactions",json!({"event_type":"transfer","currency":"INR","amount":"10.00","effective_date":"2026-11-04","movements":[{"account_id":bank["id"],"amount":"-10.00"},{"account_id":card["id"],"amount":"10.00"}],"allocations":[]}),Some("disabled-card-payment"),None).await;
        assert_eq!(blocked_payment.0,StatusCode::FORBIDDEN);
        let edit=editor.call("PATCH",&format!("transactions/{}",payment.1["id"].as_str().unwrap()),json!({"description":"No longer permitted"}),None,payment.1["revision"].as_i64()).await;
        assert_eq!(edit.0,StatusCode::FORBIDDEN);
        assert_eq!(editor.call("GET",&fund_path,json!({}),None,None).await.0,StatusCode::OK);
        assert_eq!(creator.call("PATCH",&path,due,None,saved.1["revision"].as_i64()).await.0,StatusCode::OK);
    }
}

#[tokio::test]
async fn account_available_funds_separate_goal_reserves_without_changing_ledger() {
    let (client, _) = setup().await;
    let bank = client.create("accounts", json!({"name":"Savings","subtype":"bank","currency":"INR","opening_balance":{"amount":"100000.00","as_of":"2026-09-01T00:00:00+05:30"}})).await;
    let id = bank["id"].as_str().unwrap();
    let emergency = client.create("investments/goals", json!({"name":"CC emergency","kind":"emergency","currency":"INR","target_amount":"50000.00","essential_monthly":"10000.00","target_months":5,"allocations":[{"asset_kind":"account","asset_id":id,"mode":"fixed","amount":"18462.00","readily_accessible":true}]})).await;
    client.create("investments/goals", json!({"name":"Holiday","kind":"general","currency":"INR","target_amount":"20000.00","allocations":[{"asset_kind":"account","asset_id":id,"mode":"percent","percent":"10.00","readily_accessible":true}]})).await;
    let read = || format!("accounts/{id}");
    let account = client.call("GET", &read(), json!({}), None, None).await.1;
    assert_eq!(account["balance"]["amount"], "100000.00");
    assert_eq!(account["funds"]["available"], "71538.00");
    assert_eq!(account["funds"]["reserved"], "28462.00");
    assert_eq!(account["funds"]["emergency_reserved"], "18462.00");
    assert_eq!(account["funds"]["other_reserved"], "10000.00");
    let dashboard = client.call("GET", "analytics/dashboard?from=2026-09-01&to=2026-10-01&currency=INR&scope=combined", json!({}), None, None).await.1;
    assert_eq!(dashboard["accounts"]["data"][0]["funds"], account["funds"]);
    assert_eq!(dashboard["summary"]["net_spending"], "0.00");
    let ledger = client.call("GET", &format!("accounts/{id}/ledger"), json!({}), None, None).await.1;
    assert_eq!(ledger["data"].as_array().unwrap().len(), 1); // Only the opening balance.
    let category = client.category("Spending", "expense").await;
    client.transaction("expense", "93000.00", &bank, &category, "personal").await;
    let account = client.call("GET", &read(), json!({}), None, None).await.1;
    assert_eq!(account["balance"]["amount"], "7000.00");
    assert_eq!(account["funds"]["available"], "0.00");
    assert_eq!(account["funds"]["reserved"], "7000.00");
    assert_eq!(account["funds"]["emergency_reserved"], "7000.00");
    assert_eq!(account["funds"]["other_reserved"], "0.00");
    assert_eq!(account["funds"]["reservation_shortfall"], "12162.00");
    let archived = client.call("POST", &format!("investments/goals/{}/archive", emergency["id"].as_str().unwrap()), json!({}), Some("archive-emergency-reserve"), emergency["revision"].as_i64()).await;
    assert_eq!(archived.0, StatusCode::OK, "{}", archived.1);
    let account = client.call("GET", &read(), json!({}), None, None).await.1;
    assert_eq!(account["funds"]["available"], "6300.00");
    assert_eq!(account["funds"]["emergency_reserved"], "0.00");
    let unknown = client.account("No balance", "bank").await;
    assert_eq!(unknown["funds"]["available"], Value::Null);
    let card = client.account("Card", "credit_card").await;
    assert!(card.get("funds").is_none());
}

#[tokio::test]
async fn private_goal_reserve_on_shared_account_keeps_its_name_private() {
    let (owner, _) = setup().await;
    let (member, _) = partner(&owner).await;
    let bank = owner.create("accounts", json!({"name":"Joint savings","subtype":"bank","currency":"INR","visibility":"shared","opening_balance":{"amount":"1000.00","as_of":"2026-09-01T00:00:00+05:30"}})).await;
    member.create("investments/goals", json!({"name":"Private holiday","kind":"general","currency":"INR","visibility":"private","target_amount":"500.00","allocations":[{"asset_kind":"account","asset_id":bank["id"],"mode":"fixed","amount":"200.00","readily_accessible":true}]})).await;
    let account = owner.call("GET", &format!("accounts/{}", bank["id"].as_str().unwrap()), json!({}), None, None).await.1;
    assert_eq!(account["funds"]["available"], "800.00");
    assert_eq!(account["funds"]["goals"][0]["name"], "Private goal");
    assert_eq!(account["funds"]["goals"][0]["goal_id"], Value::Null);
}

#[tokio::test]
async fn investment_family_funding_stays_with_its_payer() {
    let (owner, _) = setup().await;
    let (member, _) = partner(&owner).await;
    let owner_id = owner.call("GET", "me", json!({}), None, None).await.1["user"]["id"].clone();
    let member_id = member.call("GET", "me", json!({}), None, None).await.1["user"]["id"].clone();
    let bank = owner.create("accounts", json!({"name":"Shared bank","subtype":"bank","currency":"INR","visibility":"shared"})).await;
    let category = owner.create("categories", json!({"name":"Investing","kind":"expense","tracking_type":"investment","visibility":"shared"})).await;
    // Entered by the owner from a shared account, but explicitly paid by the other member.
    for (amount, payer) in [("25000.00", &member_id), ("2430.54", &owner_id)] {
        let mut entry = transaction("expense", amount, &bank, &category, "family");
        entry["effective_date"] = json!("2026-10-03");
        entry["paid_by_user_id"] = payer.clone();
        owner.create("transactions", entry).await;
    }
    let combined = owner.call("GET", "investments/report?month=2026-10&currency=INR&scope=combined", json!({}), None, None).await;
    assert_eq!(combined.0, StatusCode::OK, "{}", combined.1);
    assert_eq!(combined.1["net_invested"], "27430.54");
    assert_eq!(combined.1["personal_net_invested"], "2430.54");
    assert_eq!(combined.1["personal_unassigned_net"], "2430.54");
    let personal = owner.call("GET", "investments/report?month=2026-10&currency=INR&scope=personal", json!({}), None, None).await;
    assert_eq!(personal.1["net_invested"], "2430.54");
    let other = member.call("GET", "investments/report?month=2026-10&currency=INR&scope=personal", json!({}), None, None).await;
    assert_eq!(other.1["net_invested"], "25000.00");
    let household = owner.call("GET", "analytics/household?from=2026-10-01&to=2026-11-01&currency=INR", json!({}), None, None).await;
    for (person, expected) in [(&owner_id, "2430.54"), (&member_id, "25000.00")] {
        let row = household.1["data"].as_array().unwrap().iter().find(|row| row["id"] == *person).unwrap();
        assert_eq!(row["net_invested"], expected);
    }
}

#[tokio::test]
async fn investment_reports_agree_on_manual_posted_and_unassigned_monthly_flows() {
    let (client, _) = setup().await;
    let account = client.account("Bank", "bank").await;
    let category = client.create("categories", json!({"name":"Investing","kind":"expense","tracking_type":"investment"})).await;
    let food = client.category("Food", "expense").await;
    let manual = client.create("investments", json!({"name":"Monthly record","type":"investment","currency":"INR"})).await;
    let saved = client.call("PUT", &format!("investments/{}/months/2026-10", manual["id"].as_str().unwrap()), json!({"contribution":"20768.00","withdrawal":"0","value":"20768.00"}), None, Some(1)).await;
    assert_eq!(saved.0, StatusCode::OK, "{}", saved.1);
    let posted = client.create("investments", json!({"name":"Posted","type":"investment","currency":"INR"})).await;
    let saved = client.call("POST", &format!("investments/{}/contributions", posted["id"].as_str().unwrap()), json!({"amount":"45000.00","account_id":account["id"],"transaction_date":"2026-10-10"}), Some("monthly-flow-post"), Some(1)).await;
    assert_eq!(saved.0, StatusCode::OK, "{}", saved.1);
    // The month-end entry is included even if today is earlier in October.
    let mut tagged = transaction("expense", "27530.54", &account, &category, "personal");
    tagged["effective_date"] = json!("2026-10-31");
    tagged["allocations"] = json!([{"scope":"personal","category_id":category["id"],"amount":"27430.54"},{"scope":"personal","category_id":food["id"],"amount":"100.00"}]);
    client.create("transactions", tagged).await;
    let household = client.call("GET", "analytics/household?from=2026-10-01&to=2026-11-01&currency=INR", json!({}), None, None).await;
    let investments = client.call("GET", "investments/report?month=2026-10&currency=INR&scope=combined", json!({}), None, None).await;
    assert_eq!(investments.0, StatusCode::OK, "{}", investments.1);
    assert_eq!(household.1["data"][0]["net_invested"], "93198.54");
    assert_eq!(investments.1["net_invested"], household.1["data"][0]["net_invested"]);
    assert_eq!(investments.1["contributed"], "65768.00");
    assert_eq!(investments.1["unassigned_net"], "27430.54");
    assert_eq!(household.1["data"][0]["net_spending"], "100.00");
    let mut refund = transaction("refund", "30.54", &account, &category, "personal");
    refund["effective_date"] = json!("2026-10-31");
    client.create("transactions", refund).await;
    let investments = client.call("GET", "investments/report?month=2026-10&currency=INR&scope=personal", json!({}), None, None).await;
    let household = client.call("GET", "analytics/household?from=2026-10-01&to=2026-11-01&currency=INR", json!({}), None, None).await;
    assert_eq!(investments.1["unassigned_net"], "27400.00");
    assert_eq!(investments.1["net_invested"], "93168.00");
    assert_eq!(investments.1["net_invested"], household.1["data"][0]["net_invested"]);
}

#[tokio::test]
async fn household_counts_linked_investment_funding_once() {
    let (client, _) = setup().await;
    let account = client.account("Bank", "bank").await;
    let category = client.create("categories", json!({"name":"Investing","kind":"expense","tracking_type":"investment"})).await;
    let expense = client.transaction("expense", "100.00", &account, &category, "personal").await;
    let refund = client.transaction("refund", "20.00", &account, &category, "personal").await;
    let holding = client.create("investments", json!({"name":"Fund","type":"investment","currency":"INR"})).await;
    let report_path = "analytics/household?from=2026-09-01&to=2026-10-01&currency=INR";
    for (revision, entry, amount) in [(1, expense, "60.00"), (2, refund, "20.00")] {
        let linked = client.call("POST", &format!("investments/{}/linked-transactions", holding["id"].as_str().unwrap()), json!({"transaction_id":entry["id"],"amount":amount}), Some(&format!("link-{revision}")), Some(revision)).await;
        assert_eq!(linked.0, StatusCode::OK, "{}", linked.1);
        let report = client.call("GET", report_path, json!({}), None, None).await;
        assert_eq!(report.0, StatusCode::OK, "{}", report.1);
        assert_eq!(report.1["data"][0]["net_invested"], "80.00");
        let investments = client.call("GET", "investments/report?month=2026-09&currency=INR", json!({}), None, None).await;
        assert_eq!(investments.1["net_invested"], report.1["data"][0]["net_invested"]);
        assert_eq!(report.1["data"][0]["net_spending"], "0.00");
    }
}

#[tokio::test]
async fn deleting_account_retires_it_and_preserves_transactions() {
    let (owner, _) = setup().await;
    let account = owner.account("Old cash", "cash").await;
    let category = owner.category("Food", "expense").await;
    let entry = owner.transaction("expense", "42.00", &account, &category, "personal").await;
    let account_id = account["id"].as_str().unwrap();
    let path = format!("accounts/{account_id}");
    assert_eq!(owner.call("DELETE", &path, json!({}), None, Some(999)).await.0, StatusCode::CONFLICT);
    assert_eq!(owner.call("DELETE", &path, json!({}), None, Some(1)).await.0, StatusCode::NO_CONTENT);
    let listed = owner.call("GET", "accounts", json!({}), None, None).await.1;
    assert!(!listed["data"].as_array().unwrap().iter().any(|a| a["id"] == account["id"]));
    assert_eq!(owner.call("GET", &path, json!({}), None, None).await.1["active"], false);
    assert_eq!(owner.call("GET", &format!("transactions/{}", entry["id"].as_str().unwrap()), json!({}), None, None).await.0, StatusCode::OK);
    assert_eq!(owner.call("POST", "transactions", transaction("expense", "1.00", &account, &category, "personal"), None, None).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(owner.call("DELETE", &path, json!({}), None, Some(2)).await.0, StatusCode::CONFLICT);
}

#[tokio::test]
async fn expense_category_tracking_can_be_changed_without_rewriting_transactions() {
    let (owner, _) = setup().await;
    let account = owner.account("Cash", "cash").await;
    let category = owner.category("Fund contribution", "expense").await;
    let entry = owner.transaction("expense", "42.00", &account, &category, "personal").await;
    let summary_path = "analytics/summary?from=2026-09-01&to=2026-10-01&scope=personal&currency=INR";
    assert_eq!(owner.call("GET", summary_path, json!({}), None, None).await.1["net_spending"], "42.00");
    let budget = owner.create("budgets", json!({"month":"2026-09","scope":"personal","currency":"INR","expected_income":"100.00","lines":[{"category_id":category["id"],"amount":"50.00"}]})).await;
    let tracking_path = format!("budgets/{}/tracking", budget["id"].as_str().unwrap());
    assert_eq!(owner.call("GET", &tracking_path, json!({}), None, None).await.1["data"][0]["actual"], "42.00");
    let path = format!("categories/{}", category["id"].as_str().unwrap());
    let investment = owner.call("PATCH", &path, json!({"tracking_type":"investment"}), None, Some(1)).await;
    assert_eq!(investment.0, StatusCode::OK, "{}", investment.1);
    assert_eq!(investment.1["tracking_type"], "investment");
    assert_eq!(owner.call("GET", summary_path, json!({}), None, None).await.1["net_spending"], "0.00");
    assert_eq!(owner.call("GET", &tracking_path, json!({}), None, None).await.1["data"][0]["actual"], "0.00");
    let household = owner.call("GET", "analytics/household?from=2026-09-01&to=2026-10-01&currency=INR", json!({}), None, None).await.1;
    assert_eq!(household["data"][0]["net_spending"], "0.00");
    assert_eq!(household["data"][0]["net_invested"], "42.00");
    assert_eq!(owner.call("GET", &path, json!({}), None, None).await.1["tracking_type"], "investment");
    let stored = owner.call("GET", &format!("transactions/{}", entry["id"].as_str().unwrap()), json!({}), None, None).await.1;
    assert_eq!(stored["event_type"], "expense");
    assert_eq!(stored["allocations"][0]["category_id"], category["id"]);
    let subscription = owner.call("PATCH", &path, json!({"tracking_type":"subscription"}), None, Some(2)).await;
    assert_eq!(subscription.0, StatusCode::OK, "{}", subscription.1);
    assert_eq!(owner.call("GET", summary_path, json!({}), None, None).await.1["net_spending"], "42.00");
    let regular = owner.category("Supplies", "expense").await;
    let mut mixed = transaction("expense", "50.00", &account, &category, "personal");
    mixed["allocations"] = json!([
        {"category_id":category["id"],"amount":"20.00","scope":"personal"},
        {"category_id":regular["id"],"amount":"30.00","scope":"personal"}
    ]);
    owner.create("transactions", mixed).await;
    assert_eq!(owner.call("GET", summary_path, json!({}), None, None).await.1["net_spending"], "92.00");
    assert_eq!(owner.call("PATCH", &path, json!({"tracking_type":"investment"}), None, Some(3)).await.0, StatusCode::OK);
    assert_eq!(owner.call("GET", summary_path, json!({}), None, None).await.1["net_spending"], "30.00");
    let income = owner.category("Salary", "income").await;
    let rejected = owner.call("PATCH", &format!("categories/{}", income["id"].as_str().unwrap()), json!({"tracking_type":"investment"}), None, Some(1)).await;
    assert_eq!(rejected.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn family_only_mode_converts_history_and_forces_new_records() {
    let (owner, _) = setup().await;
    let (member, _) = partner(&owner).await;
    let account = owner.create("accounts", json!({"name":"Private bank","subtype":"bank","currency":"INR","visibility":"private"})).await;
    let category = owner.create("categories", json!({"name":"Food","kind":"expense","visibility":"private"})).await;
    let entry = owner.transaction("expense", "42.00", &account, &category, "personal").await;
    let settings = owner.call("GET", "settings/household", json!({}), None, None).await.1;
    let enabled = owner.call("PATCH", "settings/household", json!({"family_only":true}), None, Some(settings["revision"].as_i64().unwrap())).await;
    assert_eq!(enabled.0, StatusCode::OK, "{}", enabled.1);
    assert_eq!(enabled.1["family_only"], true);
    assert_eq!(member.call("GET", &format!("accounts/{}", account["id"].as_str().unwrap()), json!({}), None, None).await.0, StatusCode::OK);
    assert_eq!(member.call("GET", &format!("categories/{}", category["id"].as_str().unwrap()), json!({}), None, None).await.0, StatusCode::OK);
    let migrated = member.call("GET", &format!("transactions/{}", entry["id"].as_str().unwrap()), json!({}), None, None).await;
    assert_eq!(migrated.0, StatusCode::OK);
    assert_eq!(migrated.1["allocations"][0]["scope"], "family");
    let fresh = owner.transaction("expense", "15.00", &account, &category, "personal").await;
    assert_eq!(fresh["allocations"][0]["scope"], "family");
    let new_category = owner.create("categories", json!({"name":"Fuel","kind":"expense","visibility":"private"})).await;
    assert_eq!(new_category["visibility"], "shared");
    let report = owner.call("GET", "analytics/summary?from=2026-09-01&to=2026-10-01&scope=family&currency=INR", json!({}), None, None).await;
    assert_eq!(report.0, StatusCode::OK, "{}", report.1);
    assert_eq!(report.1["net_spending"], "57.00");
}

#[tokio::test]
async fn household_promotion_unlocks_shared_review_without_leaking_private_categories() {
    let (owner, _) = setup().await;
    set_family_controls(&owner,true).await;
    let (member, _) = partner(&owner).await;
    let account = owner.create("accounts", json!({"name":"Owner bank","subtype":"bank","currency":"INR","visibility":"private"})).await;
    let category = owner.create("categories", json!({"name":"Groceries","kind":"expense","visibility":"private"})).await;
    let account_id = account["id"].as_str().unwrap();
    let category_id = category["id"].as_str().unwrap();
    let member_id = member.call("GET", "me", json!({}), None, None).await.1["user"]["id"].clone();
    let mut purchase = transaction("expense","75.00",&account,&category,"personal");
    purchase["paid_by_user_id"] = member_id.clone();
    let entry = owner.create("transactions", purchase).await;
    assert_eq!(entry["paid_by_user_id"], member_id);
    assert_eq!(member.call("GET", &format!("accounts/{account_id}"), json!({}), None, None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(member.call("GET", &format!("categories/{category_id}"), json!({}), None, None).await.0, StatusCode::NOT_FOUND);
    let account_path = format!("accounts/{account_id}");
    assert_eq!(owner.call("PATCH", &account_path, json!({"visibility":"shared"}), None, Some(1)).await.0, StatusCode::CONFLICT);
    assert_eq!(owner.call("PATCH", &format!("categories/{category_id}"), json!({"visibility":"shared"}), None, Some(1)).await.0, StatusCode::OK);
    assert_eq!(owner.call("PATCH", &account_path, json!({"visibility":"shared"}), None, Some(1)).await.0, StatusCode::OK);
    assert_eq!(member.call("GET", &account_path, json!({}), None, None).await.0, StatusCode::OK);
    assert_eq!(member.call("GET", &format!("transactions/{}", entry["id"].as_str().unwrap()), json!({}), None, None).await.0, StatusCode::OK);
    assert_eq!(member.call("POST", "reconciliation/sessions", json!({"account_id":account_id,"month":"2026-10"}), Some("shared-review"), None).await.0, StatusCode::CREATED);
    let plan = owner.create("planned-items", json!({"title":"Electricity","due_date":"2026-10-20","amount":"100.00","currency":"INR","visibility":"shared"})).await;
    let listed = member.call("GET", "planned-items?month=2026-10", json!({}), None, None).await;
    assert_eq!(listed.0, StatusCode::OK, "{}", listed.1);
    assert_eq!(listed.1["data"][0]["id"], plan["id"]);
}

#[tokio::test]
async fn household_spending_uses_payer_instead_of_transaction_author() {
    let (owner, _) = setup().await;
    let (member, _) = partner(&owner).await;
    let member_id = member.call("GET", "me", json!({}), None, None).await.1["user"]["id"].clone();
    let account = owner.create("accounts",json!({"name":"Shared bank","subtype":"bank","currency":"INR","visibility":"shared"})).await;
    let category = owner.category("Groceries","expense").await;
    let mut purchase = transaction("expense","42.00",&account,&category,"family");
    purchase["paid_by_user_id"] = member_id.clone();
    purchase["effective_date"] = json!("2026-10-08");
    owner.create("transactions",purchase).await;
    let report = owner.call("GET","analytics/household?from=2026-10-01&to=2026-11-01&currency=INR",json!({}),None,None).await;
    assert_eq!(report.0,StatusCode::OK,"{}",report.1);
    let payer = report.1["data"].as_array().unwrap().iter().find(|v| v["id"] == member_id).unwrap();
    assert_eq!(payer["net_spending"],"42.00");
}

#[tokio::test]
async fn analytics_dashboard_matches_individual_reports() {
    let (client, _) = setup().await;
    let account = client.account("Checking", "bank").await;
    let category = client.category("Groceries", "expense").await;
    let mut entry = transaction("expense", "42.00", &account, &category, "personal");
    entry["effective_date"] = json!("2026-10-08");
    client.create("transactions", entry).await;
    let query = "from=2026-10-01&to=2026-11-01&scope=personal&currency=INR";
    let dashboard = client.call("GET", &format!("analytics/dashboard?{query}"), json!({}), None, None).await;
    assert_eq!(dashboard.0, StatusCode::OK, "{}", dashboard.1);
    for report in ["summary", "categories", "income-categories", "merchants", "series", "types", "accounts"] {
        let suffix = if report == "series" { "&grain=day" } else { "" };
        let individual = client.call("GET", &format!("analytics/{report}?{query}{suffix}"), json!({}), None, None).await;
        assert_eq!(individual.0, StatusCode::OK, "{}", individual.1);
        if report == "summary" {
            assert_eq!(dashboard.1[report]["net_spending"], individual.1["net_spending"]);
        } else if report == "accounts" {
            assert_eq!(dashboard.1[report]["data"][0]["signed_movements"], individual.1["data"][0]["signed_movements"]);
            assert_eq!(dashboard.1[report]["data"][0]["balance"]["amount"], individual.1["data"][0]["balance"]["amount"]);
        } else {
            assert_eq!(dashboard.1[report]["data"], individual.1["data"], "{report}");
        }
    }
}

#[tokio::test]
async fn household_report_groups_visible_activity_and_opted_in_investments() {
    let (client, _) = setup().await;
    let account = client.account("Bank", "bank").await;
    let food = client.category("Food", "expense").await;
    let salary = client.category("Salary", "income").await;
    for (kind, amount, category, scope) in [
        ("expense", "120.00", &food, "personal"),
        ("expense", "80.00", &food, "family"),
        ("income", "500.00", &salary, "family"),
    ] {
        let mut entry = transaction(kind, amount, &account, category, scope);
        entry["effective_date"] = json!("2026-10-08");
        client.create("transactions", entry).await;
    }
    let private = client
        .create(
            "investments",
            json!({"name":"Private fund","type":"investment","currency":"INR"}),
        )
        .await;
    let shared = client.create("investments",json!({"name":"Shared fund","type":"investment","currency":"INR","visibility":"shared"})).await;
    for (i, holding) in [private, shared].iter().enumerate() {
        let path = format!(
            "investments/{}/months/2026-10",
            holding["id"].as_str().unwrap()
        );
        let record = json!({"contribution":if i==0 {"20.00"} else {"30.00"},"withdrawal":"0.00","value":"50.00"});
        assert_eq!(
            client
                .call(
                    "PUT",
                    &path,
                    record,
                    Some(&format!("household-holding-{i}")),
                    Some(1)
                )
                .await
                .0,
            StatusCode::OK
        );
    }
    let response = client
        .call(
            "GET",
            "analytics/household?from=2026-10-01&to=2026-11-01&currency=INR",
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(response.0, StatusCode::OK, "{}", response.1);
    let member = &response.1["data"][0];
    assert_eq!(member["income"], "500.00");
    assert_eq!(member["net_spending"], "200.00");
    assert_eq!(member["net_invested"], "50.00");
    assert_eq!(member["categories"][0]["amount"], "200.00");
}

#[tokio::test]
async fn household_report_respects_other_members_private_records() {
    let (owner, _) = setup().await;
    set_family_controls(&owner,true).await;
    let (member, _) = partner(&owner).await;
    let account = owner
        .create(
            "accounts",
            json!({"name":"Shared cash","subtype":"cash","currency":"INR","visibility":"shared"}),
        )
        .await;
    let food = owner.category("Food", "expense").await;
    for (client, amount, scope) in [
        (&owner, "60.00", "family"),
        (&member, "20.00", "personal"),
        (&member, "30.00", "family"),
    ] {
        let mut entry = transaction("expense", amount, &account, &food, scope);
        entry["effective_date"] = json!("2026-10-08");
        client.create("transactions", entry).await;
    }
    let private = member
        .create(
            "investments",
            json!({"name":"Private","type":"investment","currency":"INR"}),
        )
        .await;
    let shared = member
        .create(
            "investments",
            json!({"name":"Shared","type":"investment","currency":"INR","visibility":"shared"}),
        )
        .await;
    for (holding, amount) in [(&private, "40.00"), (&shared, "50.00")] {
        let path = format!(
            "investments/{}/months/2026-10",
            holding["id"].as_str().unwrap()
        );
        let response = member
            .call(
                "PUT",
                &path,
                json!({"contribution":amount,"withdrawal":"0","value":amount}),
                None,
                Some(1),
            )
            .await;
        assert_eq!(response.0, StatusCode::OK, "{}", response.1);
    }
    let path = "analytics/household?from=2026-10-01&to=2026-11-01&currency=INR";
    let owner_report = owner.call("GET", path, json!({}), None, None).await.1;
    let member_report = member.call("GET", path, json!({}), None, None).await.1;
    let owner_id = owner.call("GET", "me", json!({}), None, None).await.1["user"]["id"].clone();
    let member_id = member.call("GET", "me", json!({}), None, None).await.1["user"]["id"].clone();
    let row = |report: &Value, id: &Value| {
        report["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == *id)
            .unwrap()
            .clone()
    };
    assert_eq!(row(&owner_report, &member_id)["net_spending"], "30.00");
    assert_eq!(row(&owner_report, &member_id)["net_invested"], "50.00");
    assert_eq!(row(&member_report, &member_id)["net_spending"], "50.00");
    assert_eq!(row(&member_report, &member_id)["net_invested"], "90.00");
    assert_eq!(row(&member_report, &owner_id)["net_spending"], "60.00");
}

#[tokio::test]
async fn recurring_payments_combine_ledger_and_bank_evidence_and_keep_subscription_tag() {
    let (client, pool) = setup().await;
    let account = client.account("Card", "credit_card").await;
    let category = client.category("Entertainment", "expense").await;
    for date in ["2026-01-05", "2026-02-05"] {
        let mut value = transaction("expense", "499.00", &account, &category, "personal");
        value["effective_date"] = json!(date);
        value["description"] = json!("Netflix");
        client.create("transactions", value).await;
    }
    let me = client.call("GET", "me", json!({}), None, None).await.1;
    let household = me["household"]["id"].as_str().unwrap();
    let account_id = account["id"].as_str().unwrap();
    for (index, date) in ["2026-01-05", "2026-03-05"].iter().enumerate() {
        let occurrence = format!("recurring-observation-{index}");
        sqlx::query("INSERT INTO import_occurrences(id,household_id,account_id,fingerprint,occurrence,source_refs_json) VALUES(?,?,?,?,?,?)")
            .bind(&occurrence).bind(household).bind(account_id).bind(&occurrence).bind(1_i64).bind("[]").execute(&pool).await.unwrap();
        let document = json!({"id":occurrence,"account_id":account_id,"effective_date":date,"currency":"INR","amount":"-499.00","description":"UPI/NETFLIX 12345/Payment"});
        sqlx::query("INSERT INTO bank_observations(id,household_id,account_id,effective_date,currency,amount_minor,document) VALUES(?,?,?,?,?,?,?)")
            .bind(&occurrence).bind(household).bind(account_id).bind(date).bind("INR").bind(-49900_i64).bind(document.to_string()).execute(&pool).await.unwrap();
    }
    let listed = client
        .call("GET", "recurring-transactions", json!({}), None, None)
        .await;
    assert_eq!(listed.0, StatusCode::OK, "{}", listed.1);
    let rows = listed.1["data"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["count"], 3);
    assert_eq!(rows[0]["frequency"], "monthly");
    let path = format!(
        "recurring-transactions/{}",
        rows[0]["key"].as_str().unwrap()
    );
    let tagged = client
        .call("PUT", &path, json!({"subscription":true}), None, None)
        .await;
    assert_eq!(tagged.0, StatusCode::OK, "{}", tagged.1);
    assert_eq!(tagged.1["ignored"], false);
    assert_eq!(
        client
            .call("GET", "recurring-transactions", json!({}), None, None)
            .await
            .1["data"][0]["subscription"],
        true
    );
    let ignored = client.call("PUT", &path, json!({"ignored":true}), None, None).await;
    assert_eq!(ignored.0, StatusCode::OK, "{}", ignored.1);
    assert_eq!(ignored.1["ignored"], true);
    assert_eq!(ignored.1["subscription"], false);
    let retained = client.call("GET", "recurring-transactions", json!({}), None, None).await.1;
    assert_eq!(retained["data"][0]["ignored"], true);
    let restored = client.call("PUT", &path, json!({"ignored":false}), None, None).await;
    assert_eq!(restored.0, StatusCode::OK, "{}", restored.1);
    assert_eq!(restored.1["ignored"], false);
    assert_eq!(restored.1["subscription"], false);
}

#[tokio::test]
async fn named_subscription_payments_appear_after_one_observation_and_can_be_removed() {
    let (client, _) = setup().await;
    let account = client.account("Card", "credit_card").await;
    let category = client.category("Services", "expense").await;
    for (index, name) in ["Amazon Prime", "Netflix", "Backblaze", "Vultr", "Microsoft Azure"].iter().enumerate() {
        let mut value = transaction("expense", "100.00", &account, &category, "personal");
        value["effective_date"] = json!(format!("2026-01-{:02}", index + 5));
        value["description"] = json!(name);
        client.create("transactions", value).await;
    }
    let listed = client.call("GET", "recurring-transactions", json!({}), None, None).await.1;
    let rows = listed["data"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    assert!(rows.iter().all(|row| row["subscription"] == true && row["count"] == 1));
    let path = format!("recurring-transactions/{}", rows[0]["key"].as_str().unwrap());
    let removed = client.call("PUT", &path, json!({"subscription":false}), None, None).await;
    assert_eq!(removed.0, StatusCode::OK);
    let again = client.call("GET", "recurring-transactions", json!({}), None, None).await.1;
    assert_eq!(again["data"].as_array().unwrap().iter().filter(|row| row["subscription"] == true).count(), 4);
}

#[tokio::test]
async fn bulk_scope_moves_selected_allocations_and_preserves_ledger() {
    let (client, _) = setup().await;
    let account = client.account("Bank", "bank").await;
    let category = client.category("Food", "expense").await;
    let first = client
        .transaction("expense", "120.00", &account, &category, "personal")
        .await;
    let second = client
        .transaction("expense", "75.00", &account, &category, "personal")
        .await;
    let bad = client
        .call(
            "POST",
            "transactions/bulk-scope",
            json!({"ids":[first["id"],"missing"],"scope":"family"}),
            Some("bad-bulk-scope"),
            None,
        )
        .await;
    assert_eq!(bad.0, StatusCode::NOT_FOUND);
    let path = format!("transactions/{}", first["id"].as_str().unwrap());
    assert_eq!(
        client.call("GET", &path, json!({}), None, None).await.1["allocations"][0]["scope"],
        "personal"
    );
    let moved = client
        .call(
            "POST",
            "transactions/bulk-scope",
            json!({"ids":[first["id"]],"scope":"family"}),
            Some("bulk-scope"),
            None,
        )
        .await;
    assert_eq!(moved.0, StatusCode::OK, "{}", moved.1);
    assert_eq!(moved.1["updated"], 1);
    let after = client.call("GET", &path, json!({}), None, None).await.1;
    assert_eq!(after["allocations"][0]["scope"], "family");
    assert_eq!(after["movements"], first["movements"]);
    assert_eq!(after["reconciliation_state"], first["reconciliation_state"]);
    assert_eq!(after["revision"], 2);
    let untouched = client
        .call(
            "GET",
            &format!("transactions/{}", second["id"].as_str().unwrap()),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(untouched["allocations"][0]["scope"], "personal");
}

#[tokio::test]
async fn money_manager_import_applies_family_scope_to_all_new_allocations() {
    let (client, _) = setup().await;
    let bank = client.account("Bank", "bank").await;
    let cash = client.account("Cash", "cash").await;
    let food = client.category("Food", "expense").await;
    let salary = client.category("Salary", "income").await;
    let mapping = json!({"allocation_scope":"family","account_aliases":{"Bank":bank["id"],"Cash":cash["id"]},"category_mappings":[{"source_label":"Food","event_kind":"expense","category_id":food["id"]},{"source_label":"Salary","event_kind":"income","category_id":salary["id"]}]});
    let (status, uploaded) = upload_file(
        &client,
        json!({"files":[{"source_kind":"money_manager","mapping":mapping}]}),
        "month.xlsx",
        include_bytes!("fixtures/money-manager-synthetic.xlsx"),
        "family-import",
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let batch = uploaded["id"].as_str().unwrap();
    let file = uploaded["files"][0]["id"].as_str().unwrap();
    wait_for_file(&client, batch, file).await;
    let revision = client
        .call("GET", &format!("imports/{batch}"), json!({}), None, None)
        .await
        .1["revision"]
        .as_i64()
        .unwrap();
    let committed = client
        .call(
            "POST",
            &format!("imports/{batch}/commit"),
            json!({"expected_revision":revision}),
            Some("family-commit"),
            None,
        )
        .await;
    assert_eq!(committed.0, StatusCode::OK, "{}", committed.1);
    let transactions = client
        .call("GET", "transactions", json!({}), None, None)
        .await
        .1;
    assert_eq!(transactions["data"].as_array().unwrap().len(), 4);
    assert!(
        transactions["data"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["event_type"] != "transfer")
            .all(|t| t["allocations"][0]["scope"] == "family")
    );
}

#[tokio::test]
async fn settlement_splits_and_repayments_preserve_each_persons_balance() {
    let (client, _) = setup().await;
    let account = client.account("Bank", "bank").await;
    let category = client.category("Meals", "expense").await;
    let expense = client
        .transaction("expense", "900.00", &account, &category, "personal")
        .await;
    let bad=client.call("POST","settle-ups/splits",json!({"description":"Dinner","date":"2026-10-08","currency":"INR","total":"900.00","my_share":"300.00","shares":[{"person":"Alex","amount":"200.00"}]}),Some("bad-split"),None).await;
    assert_eq!(bad.0, StatusCode::BAD_REQUEST);
    let split=client.create("settle-ups/splits",json!({"description":"Dinner","date":"2026-10-08","currency":"INR","total":"900.00","my_share":"300.00","transaction_id":expense["id"],"shares":[{"person":"Alex","amount":"250.00"},{"person":"Sam","amount":"350.00"}]})).await;
    let duplicate=client.call("POST","settle-ups/splits",json!({"description":"Dinner","date":"2026-10-08","currency":"INR","total":"900.00","my_share":"300.00","transaction_id":expense["id"],"shares":[{"person":"Alex","amount":"600.00"}]}),Some("duplicate-split"),None).await;
    assert_eq!(duplicate.0, StatusCode::CONFLICT);
    let ledger = client
        .call("GET", "transactions", json!({}), None, None)
        .await
        .1;
    assert_eq!(ledger["data"].as_array().unwrap().len(), 1);
    let alex = &split["obligations"][0];
    assert_eq!(alex["remaining"], "250.00");
    let path = format!("settle-ups/{}/repayments", alex["id"].as_str().unwrap());
    let paid = client
        .call(
            "POST",
            &path,
            json!({"amount":"100.00","date":"2026-10-09"}),
            Some("alex-paid"),
            Some(1),
        )
        .await;
    assert_eq!(paid.0, StatusCode::OK, "{}", paid.1);
    assert_eq!(paid.1["remaining"], "150.00");
    let too_small = client
        .call(
            "PATCH",
            &format!("settle-ups/{}", alex["id"].as_str().unwrap()),
            json!({"amount":"50.00"}),
            None,
            Some(2),
        )
        .await;
    assert_eq!(too_small.0, StatusCode::BAD_REQUEST);
    let remove_path = format!(
        "settle-ups/{}/repayments/{}",
        alex["id"].as_str().unwrap(),
        paid.1["repayments"][0]["id"].as_str().unwrap()
    );
    let removed = client
        .call("DELETE", &remove_path, json!({}), None, Some(2))
        .await;
    assert_eq!(removed.0, StatusCode::NO_CONTENT, "{}", removed.1);
    let reopened = client
        .call(
            "GET",
            &format!("settle-ups/{}", alex["id"].as_str().unwrap()),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(reopened.1["remaining"], "250.00");
    let excessive = client
        .call(
            "POST",
            &path,
            json!({"amount":"251.00","date":"2026-10-10"}),
            Some("too-much"),
            Some(3),
        )
        .await;
    assert_eq!(excessive.0, StatusCode::BAD_REQUEST);
    let listed = client
        .call("GET", "settle-ups", json!({}), None, None)
        .await
        .1;
    assert_eq!(listed["data"].as_array().unwrap().len(), 2);
    assert_eq!(
        listed["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["person"] == "Sam")
            .unwrap()["remaining"],
        "350.00"
    );
}

#[tokio::test]
async fn investment_months_calculate_net_additions_and_value_change() {
    let (client, _) = setup().await;
    let fund=client.create("investments",json!({"name":"Emergency fund","type":"emergency_fund","currency":"INR","target":"10000.00"})).await;
    let path = format!(
        "investments/{}/months/2026-09",
        fund["id"].as_str().unwrap()
    );
    let first = client
        .call(
            "PUT",
            &path,
            json!({"contribution":"1000.00","withdrawal":"0","value":"1010.00"}),
            None,
            Some(1),
        )
        .await;
    assert_eq!(first.0, StatusCode::OK, "{}", first.1);
    assert_eq!(first.1["gain_loss"], "10.00");
    let path2 = format!(
        "investments/{}/months/2026-10",
        fund["id"].as_str().unwrap()
    );
    let second = client
        .call(
            "PUT",
            &path2,
            json!({"contribution":"200.00","withdrawal":"100.00","value":"1140.00"}),
            None,
            Some(2),
        )
        .await;
    assert_eq!(second.0, StatusCode::OK, "{}", second.1);
    assert_eq!(second.1["net_contributions"], "1100.00");
    assert_eq!(second.1["gain_loss"], "40.00");
    let invalid = client
        .call(
            "PUT",
            &path2,
            json!({"contribution":"0","withdrawal":"2000.00","value":"0"}),
            None,
            Some(3),
        )
        .await;
    assert_eq!(invalid.0, StatusCode::BAD_REQUEST);
    let corrected = client
        .call(
            "PUT",
            &path2,
            json!({"contribution":"200.00","withdrawal":"100.00","value":"1150.00"}),
            None,
            Some(3),
        )
        .await;
    assert_eq!(corrected.0, StatusCode::OK, "{}", corrected.1);
    assert_eq!(corrected.1["gain_loss"], "50.00");
    assert_eq!(corrected.1["records"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn bulk_investment_values_are_dated_atomic_and_require_zero_confirmation() {
    let (client, _) = setup().await;
    let first = client.create("investments", json!({"name":"First","type":"investment","currency":"INR","opening_value":"100000.00","opening_month":"2026-09"})).await;
    let second = client.create("investments", json!({"name":"Second","type":"investment","currency":"INR"})).await;
    let first_id = first["id"].as_str().unwrap();
    let second_id = second["id"].as_str().unwrap();
    let invalid = client.call("POST", "investments/valuations/bulk", json!({"items":[
        {"holding_id":first_id,"revision":1,"value":"114000.00","valuation_date":"2026-10-20"},
        {"holding_id":second_id,"revision":1,"value":"0","valuation_date":"2026-10-20"}
    ]}), Some("bulk-invalid"), None).await;
    assert_eq!(invalid.0, StatusCode::BAD_REQUEST, "{}", invalid.1);
    let unchanged = client.call("GET", &format!("investments/{first_id}"), json!({}), None, None).await.1;
    assert_eq!(unchanged["revision"], 1);
    let saved = client.call("POST", "investments/valuations/bulk", json!({"items":[
        {"holding_id":first_id,"revision":1,"value":"114000.00","valuation_date":"2026-10-20","source":"manual"},
        {"holding_id":second_id,"revision":1,"value":"0","valuation_date":"2026-10-20","confirm_zero":true}
    ]}), Some("bulk-valid"), None).await;
    assert_eq!(saved.0, StatusCode::OK, "{}", saved.1);
    assert_eq!(saved.1["data"][0]["current_value"], "114000.00");
    assert_eq!(saved.1["data"][0]["records"][0]["valuation_date"], "2026-10-20");
    assert_eq!(saved.1["data"][1]["current_value"], "0.00");
    let future = client.call("POST", "investments/valuations/bulk", json!({"items":[{"holding_id":first_id,"revision":2,"value":"1.00","valuation_date":"2099-01-01"}]}), Some("bulk-future"), None).await;
    assert_eq!(future.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn period_performance_requires_boundary_values_and_accounts_for_flows() {
    let (client, _) = setup().await;
    for (name, contribution, withdrawal, closing, expected) in [
        ("Addition", "10000.00", "0.00", "114000.00", "4000.00"),
        ("Withdrawal", "0.00", "20000.00", "85000.00", "5000.00"),
    ] {
        let holding = client.create("investments", json!({"name":name,"type":"investment","currency":"INR","opening_value":"100000.00","opening_month":"2026-09"})).await;
        let key = holding["id"].as_str().unwrap();
        let month = client.call("PUT", &format!("investments/{key}/months/2026-09"), json!({"contribution":contribution,"withdrawal":withdrawal,"value":null}), None, Some(1)).await;
        assert_eq!(month.0, StatusCode::OK, "{}", month.1);
        let valuation = client.call("POST", "investments/valuations/bulk", json!({"items":[{"holding_id":key,"revision":2,"value":closing,"valuation_date":"2026-09-30"}]}), Some(&format!("period-{name}")), None).await;
        assert_eq!(valuation.0, StatusCode::OK, "{}", valuation.1);
        assert_eq!(valuation.1["data"][0]["records"][0]["period_performance"], expected);
    }
    let incomplete = client.create("investments", json!({"name":"Incomplete","type":"investment","currency":"INR"})).await;
    let key = incomplete["id"].as_str().unwrap();
    let valuation = client.call("POST", "investments/valuations/bulk", json!({"items":[{"holding_id":key,"revision":1,"value":"900.00","valuation_date":"2026-09-30"}]}), Some("period-incomplete"), None).await;
    assert_eq!(valuation.1["data"][0]["records"][0]["period_performance"], Value::Null);
}

#[tokio::test]
async fn full_history_fifo_separates_realized_and_unrealized_result() {
    let (client, _) = setup().await;
    let holding = client.create("investments",json!({"name":"Shares","type":"investment","asset_class":"stock_market","tracking_mode":"full_history","currency":"INR"})).await;
    let key = holding["id"].as_str().unwrap();
    let bought = client.call("POST",&format!("investments/{key}/events"),json!({"type":"purchase","trade_date":"2026-09-01","amount":"100000.00","units":"100","source_id":"trade-1"}),Some("fifo-buy"),Some(1)).await;
    assert_eq!(bought.0,StatusCode::CREATED,"{}",bought.1);
    let duplicate = client.call("POST",&format!("investments/{key}/events"),json!({"type":"purchase","trade_date":"2026-09-01","amount":"100000.00","units":"100","source_id":"trade-1"}),Some("fifo-duplicate"),Some(2)).await;
    assert_eq!(duplicate.0,StatusCode::CONFLICT);
    let sold = client.call("POST",&format!("investments/{key}/events"),json!({"type":"sale","trade_date":"2026-09-15","amount":"60000.00","units":"50"}),Some("fifo-sell"),Some(2)).await;
    assert_eq!(sold.0,StatusCode::CREATED,"{}",sold.1);
    assert_eq!(sold.1["remaining_cost_basis"],"50000.00");
    assert_eq!(sold.1["realized_gain_loss"],"10000.00");
    assert_eq!(sold.1["remaining_units"],"50.00000000");
    let valued = client.call("POST","investments/valuations/bulk",json!({"items":[{"holding_id":key,"revision":3,"value":"55000.00","valuation_date":"2026-09-30"}]}),Some("fifo-value"),None).await;
    assert_eq!(valued.0,StatusCode::OK,"{}",valued.1);
    assert_eq!(valued.1["data"][0]["unrealized_gain_loss"],"5000.00");
    assert_eq!(valued.1["data"][0]["gain_loss"],"15000.00");
}

#[tokio::test]
async fn investment_csv_preview_commits_selected_rows_once_and_reviews_conflicts() {
    let (client, _) = setup().await;
    let holding = client.create("investments",json!({"name":"Imported fund","type":"investment","tracking_mode":"full_history","currency":"INR"})).await;
    let key = holding["id"].as_str().unwrap();
    let path = format!("investments/{key}/events");
    let source = "type,trade_date,amount,units,charges,source_id,note\npurchase,2026-09-01,1000.00,10,0,ref-1,First\npurchase,2026-09-02,500.00,5,0,ref-2,Second\n";
    let payload = json!({"source":"Broker A","csv":source});
    let preview = client.call("POST",&format!("{path}/import-preview"),payload.clone(),Some("csv-preview"),None).await;
    assert_eq!(preview.0,StatusCode::OK,"{}",preview.1);
    assert_eq!(preview.1["ready"],2);
    let mut commit = payload.clone();
    commit["preview_hash"] = preview.1["preview_hash"].clone();
    commit["selected_rows"] = json!([0,1]);
    let imported = client.call("POST",&format!("{path}/import-commit"),commit,Some("csv-commit"),Some(1)).await;
    assert_eq!(imported.0,StatusCode::OK,"{}",imported.1);
    assert_eq!(imported.1["imported"],2);
    assert_eq!(imported.1["holding"]["remaining_units"],"15.00000000");
    let repeated = client.call("POST",&format!("{path}/import-preview"),payload.clone(),Some("csv-repeat"),None).await;
    assert_eq!(repeated.1["rows"][0]["status"],"existing");
    assert_eq!(repeated.1["rows"][1]["status"],"existing");
    let changed = client.call("POST",&format!("{path}/import-preview"),json!({"source":"Broker A","csv":source.replace("1000.00","1100.00")}),Some("csv-changed"),None).await;
    assert_eq!(changed.1["rows"][0]["status"],"changed_source");
    let ambiguous = client.call("POST",&format!("{path}/import-preview"),json!({"source":"Broker A","csv":"type,trade_date,amount,units\npurchase,2026-09-03,100.00,1\npurchase,2026-09-03,100.00,1\n"}),Some("csv-ambiguous"),None).await;
    assert_eq!(ambiguous.1["rows"][0]["status"],"needs_reference");
    assert_eq!(ambiguous.1["rows"][1]["status"],"needs_reference");
    let another = json!({"source":"Broker A","csv":"type,trade_date,amount,units,source_id\npurchase,2026-09-01,1000.00,10,ref-3\n"});
    let duplicate_preview = client.call("POST",&format!("{path}/import-preview"),another.clone(),Some("csv-possible-duplicate"),None).await;
    assert_eq!(duplicate_preview.1["rows"][0]["status"],"possible_duplicate");
    let mut duplicate_commit = another.clone();
    duplicate_commit["preview_hash"] = duplicate_preview.1["preview_hash"].clone();
    duplicate_commit["selected_rows"] = json!([0]);
    let blocked = client.call("POST",&format!("{path}/import-commit"),duplicate_commit.clone(),Some("csv-duplicate-blocked"),Some(2)).await;
    assert_eq!(blocked.0,StatusCode::CONFLICT);
    duplicate_commit["confirmed_duplicate_rows"] = json!([0]);
    let confirmed = client.call("POST",&format!("{path}/import-commit"),duplicate_commit,Some("csv-duplicate-confirmed"),Some(2)).await;
    assert_eq!(confirmed.0,StatusCode::OK,"{}",confirmed.1);
    assert_eq!(confirmed.1["holding"]["remaining_units"],"25.00000000");
    let invalid_sale = json!({"source":"Broker A","csv":"type,trade_date,amount,units,source_id\nsale,2026-09-04,200.00,2,sale-ok\nsale,2026-09-05,5000.00,50,sale-too-many\n"});
    let sale_preview = client.call("POST",&format!("{path}/import-preview"),invalid_sale.clone(),Some("csv-sale-preview"),None).await;
    assert_eq!(sale_preview.1["ready"],2);
    let mut sale_commit = invalid_sale;
    sale_commit["preview_hash"] = sale_preview.1["preview_hash"].clone();
    sale_commit["selected_rows"] = json!([0,1]);
    let rejected = client.call("POST",&format!("{path}/import-commit"),sale_commit,Some("csv-sale-rejected"),Some(3)).await;
    assert_eq!(rejected.0,StatusCode::BAD_REQUEST);
    let unchanged = client.call("GET",&format!("investments/{key}"),json!({}),None,None).await;
    assert_eq!(unchanged.1["remaining_units"],"25.00000000");
    assert_eq!(unchanged.1["events"].as_array().unwrap().len(),3);
    let old_commit = client.call("POST",&format!("{path}/import-commit"),json!({"source":"Broker A","csv":source,"preview_hash":preview.1["preview_hash"],"selected_rows":[0],"revision":1}),Some("csv-stale"),Some(2)).await;
    assert_eq!(old_commit.0,StatusCode::CONFLICT);
}

#[tokio::test]
async fn full_history_xirr_requires_complete_dated_flows_and_current_value() {
    let (client, _) = setup().await;
    let holding = client.create("investments",json!({"name":"Annual fund","type":"investment","tracking_mode":"full_history","currency":"INR"})).await;
    let key = holding["id"].as_str().unwrap();
    let purchase = client.call("POST",&format!("investments/{key}/events"),json!({"type":"purchase","trade_date":"2025-10-01","amount":"1000.00","units":"10"}),Some("xirr-buy"),Some(1)).await;
    assert_eq!(purchase.0,StatusCode::CREATED,"{}",purchase.1);
    assert_eq!(purchase.1["xirr_percent"],Value::Null);
    let valued = client.call("POST","investments/valuations/bulk",json!({"items":[{"holding_id":key,"revision":2,"value":"1100.00","valuation_date":"2026-10-01"}]}),Some("xirr-value"),None).await;
    assert_eq!(valued.0,StatusCode::OK,"{}",valued.1);
    assert_eq!(valued.1["data"][0]["xirr_percent"],"10.00");
    assert_eq!(valued.1["data"][0]["xirr_as_of"],"2026-10-01");
    let newer = client.call("POST",&format!("investments/{key}/events"),json!({"type":"purchase","trade_date":"2026-10-02","amount":"100.00","units":"1"}),Some("xirr-newer"),Some(3)).await;
    assert_eq!(newer.0,StatusCode::CREATED,"{}",newer.1);
    assert_eq!(newer.1["xirr_percent"],Value::Null);
    assert_eq!(newer.1["xirr_reason"],"valuation_predates_activity");
}

#[tokio::test]
async fn historical_holding_detail_excludes_future_trades_and_fifo_results() {
    let (client, _) = setup().await;
    let holding = client.create("investments",json!({"name":"Historical fund","type":"investment","tracking_mode":"full_history","currency":"INR"})).await;
    let key = holding["id"].as_str().unwrap();
    client.call("POST",&format!("investments/{key}/events"),json!({"type":"purchase","trade_date":"2026-09-01","amount":"1000.00","units":"10"}),Some("history-buy"),Some(1)).await;
    client.call("POST","investments/valuations/bulk",json!({"items":[{"holding_id":key,"revision":2,"value":"1200.00","valuation_date":"2026-09-30"}]}),Some("history-value"),None).await;
    let sale = client.call("POST",&format!("investments/{key}/events"),json!({"type":"sale","trade_date":"2026-10-01","amount":"600.00","units":"5"}),Some("history-sale"),Some(3)).await;
    assert_eq!(sale.0,StatusCode::CREATED,"{}",sale.1);
    assert_eq!(sale.1["remaining_units"],"5.00000000");
    let september = client.call("GET",&format!("investments/{key}?month=2026-09"),json!({}),None,None).await;
    assert_eq!(september.0,StatusCode::OK,"{}",september.1);
    assert_eq!(september.1["events"].as_array().unwrap().len(),1);
    assert_eq!(september.1["remaining_units"],"10.00000000");
    assert_eq!(september.1["remaining_cost_basis"],"1000.00");
    assert_eq!(september.1["current_value"],"1200.00");
    assert_eq!(september.1["unrealized_gain_loss"],"200.00");
    assert_eq!(september.1["realized_gain_loss"],"0.00");
    assert_eq!(client.call("GET",&format!("investments/{key}?month=2026-99"),json!({}),None,None).await.0,StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn unit_price_valuation_uses_units_on_observation_date_and_exact_rounding() {
    let (client, _) = setup().await;
    let holding = client.create("investments",json!({"name":"Unit fund","type":"investment","tracking_mode":"full_history","currency":"INR"})).await;
    let key = holding["id"].as_str().unwrap();
    client.call("POST",&format!("investments/{key}/events"),json!({"type":"purchase","trade_date":"2026-09-01","amount":"100.00","units":"1.25"}),Some("price-first"),Some(1)).await;
    client.call("POST",&format!("investments/{key}/events"),json!({"type":"purchase","trade_date":"2026-10-01","amount":"100.00","units":"1"}),Some("price-later"),Some(2)).await;
    let price = client.call("POST","investments/valuations/bulk",json!({"items":[{"holding_id":key,"revision":3,"price":"1000.12345678","valuation_date":"2026-09-30"}]}),Some("price-value"),None).await;
    assert_eq!(price.0,StatusCode::OK,"{}",price.1);
    let september = price.1["data"][0]["records"].as_array().unwrap().iter().find(|record| record["month"]=="2026-09").unwrap();
    assert_eq!(september["value"],"1250.15");
    assert_eq!(september["unit_price"],"1000.12345678");
    assert_eq!(september["valuation_mode"],"unit_price");
    let zero = client.call("POST","investments/valuations/bulk",json!({"items":[{"holding_id":key,"revision":4,"price":"0","valuation_date":"2026-10-02"}]}),Some("price-zero"),None).await;
    assert_eq!(zero.0,StatusCode::BAD_REQUEST);
    let confirmed = client.call("POST","investments/valuations/bulk",json!({"items":[{"holding_id":key,"revision":4,"price":"0","valuation_date":"2026-10-02","confirm_zero":true}]}),Some("price-zero-confirmed"),None).await;
    assert_eq!(confirmed.0,StatusCode::OK,"{}",confirmed.1);
    assert_eq!(confirmed.1["data"][0]["current_value"],"0.00");
}

#[tokio::test]
async fn full_history_evidence_links_without_a_second_trade_or_debit() {
    let (client, _) = setup().await;
    let bank = client.account("Bank","bank").await;
    let category = client.create("categories",json!({"name":"Investments","kind":"expense","tracking_type":"investment"})).await;
    let debit = client.transaction("expense","1000.00",&bank,&category,"personal").await;
    let holding = client.create("investments",json!({"name":"Fund","type":"investment","tracking_mode":"full_history","currency":"INR"})).await;
    let key = holding["id"].as_str().unwrap();
    let purchase = client.call("POST",&format!("investments/{key}/events"),json!({"type":"purchase","trade_date":"2026-09-15","amount":"1000.00","units":"10"}),Some("event-purchase"),Some(1)).await;
    assert_eq!(purchase.0,StatusCode::CREATED,"{}",purchase.1);
    let event_id = purchase.1["events"][0]["id"].as_str().unwrap();
    let linked = client.call("POST",&format!("investments/{key}/events/{event_id}/evidence"),json!({"transaction_id":debit["id"],"amount":"1000.00"}),Some("event-evidence"),Some(2)).await;
    assert_eq!(linked.0,StatusCode::OK,"{}",linked.1);
    assert_eq!(linked.1["remaining_units"],"10.00000000");
    assert_eq!(linked.1["events"].as_array().unwrap().len(),1);
    let report = client.call("GET","investments/report?month=2026-09&currency=INR&scope=personal",json!({}),None,None).await;
    assert_eq!(report.1["contributed"],"1000.00");
    assert_eq!(client.call("GET","transactions?event_type=investment",json!({}),None,None).await.1["data"].as_array().unwrap().len(),0);
    let blocked = client.call("POST",&format!("investments/{key}/events/{event_id}/reverse"),json!({"reason":"Correction"}),Some("event-blocked-reversal"),Some(3)).await;
    assert_eq!(blocked.0,StatusCode::CONFLICT);
    let unlinked = client.call("DELETE",&format!("investments/{key}/events/{event_id}/evidence/{}",debit["id"].as_str().unwrap()),json!({}),None,Some(3)).await;
    assert_eq!(unlinked.0,StatusCode::OK,"{}",unlinked.1);
    assert_eq!(unlinked.1["remaining_units"],"10.00000000");
    let reversed = client.call("POST",&format!("investments/{key}/events/{event_id}/reverse"),json!({"reason":"Duplicate trade"}),Some("event-reversal"),Some(4)).await;
    assert_eq!(reversed.0,StatusCode::OK,"{}",reversed.1);
    assert_eq!(reversed.1["remaining_units"],"0.00000000");
}

#[tokio::test]
async fn full_history_broker_cash_purchase_is_internal_after_external_funding() {
    let (client, _) = setup().await;
    let bank = client.create("accounts",json!({"name":"Bank","subtype":"bank","currency":"INR","opening_balance":{"amount":"20000.00","as_of":"2026-10-01T00:00:00+05:30"}})).await;
    let wallet = client.create("accounts",json!({"name":"Broker cash","subtype":"investment_cash","currency":"INR","opening_balance":{"amount":"0.00","as_of":"2026-10-01T00:00:00+05:30"}})).await;
    client.create("transactions",json!({"event_type":"transfer","amount":"20000.00","currency":"INR","effective_date":"2026-10-05","description":"Fund broker","movements":[{"account_id":bank["id"],"amount":"-20000.00"},{"account_id":wallet["id"],"amount":"20000.00"}],"allocations":[]})).await;
    let holding = client.create("investments",json!({"name":"Stock","type":"investment","asset_class":"stock_market","tracking_mode":"full_history","currency":"INR"})).await;
    let key = holding["id"].as_str().unwrap();
    let bought = client.call("POST",&format!("investments/{key}/events"),json!({"type":"purchase","trade_date":"2026-10-10","amount":"12000.00","units":"10","account_id":wallet["id"]}),Some("broker-event"),Some(1)).await;
    assert_eq!(bought.0,StatusCode::CREATED,"{}",bought.1);
    assert!(bought.1["events"][0]["transaction_id"].is_string());
    let report = client.call("GET","investments/report?month=2026-10&currency=INR",json!({}),None,None).await;
    assert_eq!(report.1["contributed"],"20000.00");
    assert_eq!(report.1["cash_total"],"8000.00");
    let reversed = client.call("POST",&format!("investments/{key}/events/{}/reverse",bought.1["events"][0]["id"].as_str().unwrap()),json!({"reason":"Trade cancelled"}),Some("reverse-broker-event"),Some(2)).await;
    assert_eq!(reversed.0,StatusCode::OK,"{}",reversed.1);
    let restored = client.call("GET","investments/report?month=2026-10&currency=INR",json!({}),None,None).await;
    assert_eq!(restored.1["cash_total"],"20000.00");
}

#[tokio::test]
async fn archived_holding_keeps_history_and_blocks_new_activity() {
    let (client, _) = setup().await;
    let holding = client.create("investments", json!({"name":"Old fund","type":"investment","currency":"INR","opening_value":"100.00","opening_month":"2026-09"})).await;
    let key = holding["id"].as_str().unwrap();
    let archived = client.call("POST", &format!("investments/{key}/archive"), json!({}), Some("archive-fund"), Some(1)).await;
    assert_eq!(archived.0, StatusCode::OK, "{}", archived.1);
    assert_eq!(archived.1["archived"], true);
    assert_eq!(archived.1["current_value"], "100.00");
    let detail = client.call("GET", &format!("investments/{key}"), json!({}), None, None).await;
    assert_eq!(detail.0, StatusCode::OK);
    let attempted = client.call("PUT", &format!("investments/{key}/months/2026-10"), json!({"contribution":"0","withdrawal":"0","value":"110.00"}), None, Some(2)).await;
    assert_eq!(attempted.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn holding_with_history_must_be_archived_instead_of_deleted() {
    let (client, _) = setup().await;
    let holding = client.create("investments", json!({"name":"Tracked fund","type":"investment","currency":"INR","opening_value":"100.00","opening_month":"2026-09"})).await;
    let key = holding["id"].as_str().unwrap();
    let deleted = client.call("DELETE", &format!("investments/{key}"), json!({}), None, Some(1)).await;
    assert_eq!(deleted.0, StatusCode::CONFLICT, "{}", deleted.1);
    let archived = client.call("POST", &format!("investments/{key}/archive"), json!({}), Some("archive-tracked"), Some(1)).await;
    assert_eq!(archived.0, StatusCode::OK, "{}", archived.1);
    assert_eq!(archived.1["opening_value"], "100.00");
}

#[tokio::test]
async fn shared_holding_keeps_dated_economic_ownership_and_private_holdings_hidden() {
    let (owner, _) = setup().await;
    let (member, _) = partner(&owner).await;
    let own_id = owner.call("GET", "me", json!({}), None, None).await.1["user"]["id"].as_str().unwrap().to_owned();
    let member_id = member.call("GET", "me", json!({}), None, None).await.1["user"]["id"].as_str().unwrap().to_owned();
    let private = owner.create("investments", json!({"name":"Hidden","type":"investment","currency":"INR"})).await;
    let shared = owner.create("investments", json!({"name":"Joint","type":"investment","currency":"INR","visibility":"shared","ownership":[{"user_id":own_id,"percent":"60.00"},{"user_id":member_id,"percent":"40.00"}]})).await;
    let list = member.call("GET", "investments", json!({}), None, None).await.1;
    assert_eq!(list["data"].as_array().unwrap().len(), 1);
    assert_eq!(list["data"][0]["id"], shared["id"]);
    assert_eq!(member.call("GET", &format!("investments/{}", private["id"].as_str().unwrap()), json!({}), None, None).await.0, StatusCode::NOT_FOUND);
    let path = format!("investments/{}/ownership-changes", shared["id"].as_str().unwrap());
    let changed = owner.call("POST", &path, json!({"effective_date":"2026-10-15","shares":[{"user_id":own_id,"percent":"20.00"},{"user_id":member_id,"percent":"80.00"}]}), Some("change-joint-shares"), Some(1)).await;
    assert_eq!(changed.0, StatusCode::OK, "{}", changed.1);
    assert_eq!(changed.1["ownership_history"][0]["shares"][0]["percent"], "60.00");
    assert_eq!(changed.1["ownership_history"][1]["shares"][0]["percent"], "20.00");
    let bank = owner.create("accounts", json!({"name":"Shared bank","subtype":"bank","currency":"INR","visibility":"shared"})).await;
    let posted = owner.call("POST", &format!("investments/{}/contributions", shared["id"].as_str().unwrap()), json!({"amount":"10000.00","account_id":bank["id"],"transaction_date":"2026-10-10"}), Some("joint-contribution"), Some(2)).await;
    assert_eq!(posted.0, StatusCode::OK, "{}", posted.1);
    let owner_report = owner.call("GET", "investments/report?month=2026-10&currency=INR&scope=personal", json!({}), None, None).await;
    let member_report = member.call("GET", "investments/report?month=2026-10&currency=INR&scope=personal", json!({}), None, None).await;
    assert_eq!(owner_report.1["contributed"], "10000.00");
    assert_eq!(member_report.1["contributed"], "0.00");
    assert_eq!(owner_report.1["attributed_contributed"], "6000.00");
    assert_eq!(member_report.1["attributed_contributed"], "4000.00");
    assert_eq!(member.call("POST", &path, json!({"effective_date":"2026-11-01","shares":[{"user_id":own_id,"percent":"100.00"}]}), Some("member-change-shares"), Some(2)).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn broker_cash_transfer_and_purchase_count_external_funding_once() {
    let (client, _) = setup().await;
    let bank = client.create("accounts", json!({"name":"Bank","subtype":"bank","currency":"INR","opening_balance":{"amount":"20000.00","as_of":"2026-10-01T00:00:00+05:30"}})).await;
    let wallet = client.create("accounts", json!({"name":"Broker cash","subtype":"investment_cash","currency":"INR","opening_balance":{"amount":"0.00","as_of":"2026-10-01T00:00:00+05:30"}})).await;
    let transfer = client.create("transactions", json!({"event_type":"transfer","amount":"20000.00","currency":"INR","effective_date":"2026-10-05","description":"Fund broker","movements":[{"account_id":bank["id"],"amount":"-20000.00"},{"account_id":wallet["id"],"amount":"20000.00"}],"allocations":[]})).await;
    assert_eq!(transfer["event_type"], "transfer");
    let holding = client.create("investments", json!({"name":"Stock","type":"investment","asset_class":"stock_market","currency":"INR"})).await;
    let bought = client.call("POST", &format!("investments/{}/contributions",holding["id"].as_str().unwrap()), json!({"amount":"12000.00","account_id":wallet["id"],"transaction_date":"2026-10-10","value":"12000.00"}), Some("broker-purchase"), Some(1)).await;
    assert_eq!(bought.0, StatusCode::OK, "{}", bought.1);
    let report = client.call("GET", "investments/report?month=2026-10&currency=INR", json!({}), None, None).await;
    assert_eq!(report.0, StatusCode::OK, "{}", report.1);
    assert_eq!(report.1["contributed"], "20000.00");
    assert_eq!(report.1["cash_total"], "8000.00");
    let household = client.call("GET", "analytics/household?from=2026-10-01&to=2026-11-01&currency=INR", json!({}), None, None).await;
    assert_eq!(household.1["data"][0]["net_invested"], "20000.00");
    assert_eq!(report.1["net_invested"], household.1["data"][0]["net_invested"]);
    assert_eq!(report.1["cash_coverage"], 1);
    assert_eq!(bought.1["current_value"], "12000.00");
}

#[tokio::test]
async fn emergency_goal_reserves_existing_asset_once_and_caps_other_goals() {
    let (client, _) = setup().await;
    let savings = client.create("accounts", json!({"name":"Savings","subtype":"bank","currency":"INR","opening_balance":{"amount":"1000.00","as_of":"2026-09-01T00:00:00+05:30"}})).await;
    let asset = json!({"asset_kind":"account","asset_id":savings["id"],"mode":"fixed","amount":"600.00","readily_accessible":true});
    let emergency = client.create("investments/goals", json!({"name":"Emergency","kind":"emergency","currency":"INR","target_amount":"6000.00","target_months":6,"essential_monthly":"1000.00","allocations":[asset]})).await;
    assert_eq!(emergency["allocated_value"], "600.00");
    assert_eq!(emergency["months_covered"], "0.60");
    let over = client.call("POST", "investments/goals", json!({"name":"Holiday","kind":"general","currency":"INR","target_amount":"500.00","allocations":[{"asset_kind":"account","asset_id":savings["id"],"mode":"fixed","amount":"500.00","readily_accessible":false}]}), Some("goal-over"), None).await;
    assert_eq!(over.0, StatusCode::CONFLICT, "{}", over.1);
    let second = client.create("investments/goals", json!({"name":"Holiday","kind":"general","currency":"INR","target_amount":"400.00","allocations":[{"asset_kind":"account","asset_id":savings["id"],"mode":"fixed","amount":"400.00","readily_accessible":false}]})).await;
    assert_eq!(second["allocated_value"], "400.00");
    let balance = client.call("GET", &format!("accounts/{}",savings["id"].as_str().unwrap()),json!({}),None,None).await.1;
    assert_eq!(balance["balance"]["amount"], "1000.00");
}

#[tokio::test]
async fn investment_sip_schedule_is_validated_and_does_not_record_contributions() {
    let (client, _) = setup().await;
    let created = client.create("investments", json!({"name":"Index fund","type":"investment","currency":"INR","sip":{"amount":"1500.00","day":31,"start_month":"2026-10","status":"active"}})).await;
    let path = format!("investments/{}", created["id"].as_str().unwrap());
    assert_eq!(created["sip"]["amount"], "1500.00");
    assert_eq!(created["net_contributions"], "0.00");
    assert_eq!(created["current_value"], Value::Null);

    let paused = client.call("PATCH", &path, json!({"sip":{"amount":"2000.00","day":15,"start_month":"2026-10","end_month":"2027-03","status":"paused"}}), None, Some(1)).await;
    assert_eq!(paused.0, StatusCode::OK, "{}", paused.1);
    assert_eq!(paused.1["sip"]["status"], "paused");
    let invalid = client.call("PATCH", &path, json!({"sip":{"amount":"2000.00","day":15,"start_month":"2026-10","end_month":"2026-09","status":"active"}}), None, Some(2)).await;
    assert_eq!(invalid.0, StatusCode::BAD_REQUEST);
    let removed = client.call("PATCH", &path, json!({"sip":null}), None, Some(2)).await;
    assert_eq!(removed.0, StatusCode::OK, "{}", removed.1);
    assert_eq!(removed.1["sip"], Value::Null);
    let fund = client.call("POST", "investments", json!({"name":"Reserve","type":"emergency_fund","currency":"INR","sip":{"amount":"100.00","day":1,"start_month":"2026-10","status":"active"}}), Some("sip-fund-invalid"), None).await;
    assert_eq!(fund.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn sip_changes_keep_prior_month_schedule() {
    let (client, _) = setup().await;
    let bank = client.account("Bank","bank").await;
    let holding = client.create("investments",json!({"name":"Fund","type":"investment","currency":"INR","sip":{"amount":"500.00","day":15,"start_month":"2026-09","status":"active"}})).await;
    let key = holding["id"].as_str().unwrap();
    let changed = client.call("PATCH",&format!("investments/{key}"),json!({"sip":{"amount":"700.00","day":20,"start_month":"2026-09","status":"active"},"sip_effective_month":"2026-10"}),None,Some(1)).await;
    assert_eq!(changed.0,StatusCode::OK,"{}",changed.1);
    assert_eq!(changed.1["sip_history"].as_array().unwrap().len(),2);
    let september = client.call("POST",&format!("investments/{key}/sip/2026-09/process"),json!({"account_id":bank["id"],"transaction_date":"2026-09-15"}),Some("old-sip"),Some(2)).await;
    assert_eq!(september.0,StatusCode::OK,"{}",september.1);
    assert_eq!(september.1["records"][0]["contribution"],"500.00");
    let october = client.call("POST",&format!("investments/{key}/sip/2026-10/process"),json!({"account_id":bank["id"],"transaction_date":"2026-10-20"}),Some("new-sip"),Some(3)).await;
    assert_eq!(october.0,StatusCode::OK,"{}",october.1);
    assert_eq!(october.1["records"][1]["contribution"],"700.00");
}

#[tokio::test]
async fn sip_payment_match_waits_for_allotment_without_posting_activity() {
    let (client, _) = setup().await;
    let bank = client.account("Bank", "bank").await;
    let category = client.create("categories",json!({"name":"Investment","kind":"expense","tracking_type":"investment"})).await;
    let debit = client.transaction("expense","500.00",&bank,&category,"personal").await;
    let holding = client.create("investments",json!({"name":"Fund","type":"investment","currency":"INR","sip":{"amount":"500.00","day":15,"start_month":"2026-09","status":"active"}})).await;
    let key = holding["id"].as_str().unwrap();
    let matched = client.call("POST",&format!("investments/{key}/sip/2026-09/status"),json!({"status":"payment_found","transaction_id":debit["id"]}),Some("sip-found"),Some(1)).await;
    assert_eq!(matched.0,StatusCode::OK,"{}",matched.1);
    assert_eq!(matched.1["sip_occurrences"][0]["status"],"payment_found");
    assert_eq!(matched.1["net_contributions"],"0.00");
    assert_eq!(matched.1["current_value"],Value::Null);
    assert_eq!(matched.1["records"].as_array().unwrap().len(),0);
    let other = client.create("investments",json!({"name":"Other fund","type":"investment","currency":"INR","sip":{"amount":"500.00","day":15,"start_month":"2026-09","status":"active"}})).await;
    let duplicate = client.call("POST",&format!("investments/{}/sip/2026-09/status",other["id"].as_str().unwrap()),json!({"status":"payment_found","transaction_id":debit["id"]}),Some("sip-duplicate-match"),Some(1)).await;
    assert_eq!(duplicate.0,StatusCode::CONFLICT,"{}",duplicate.1);
    let blocked = client.call("DELETE",&format!("transactions/{}",debit["id"].as_str().unwrap()),json!({"reason":"Remove"}),None,Some(1)).await;
    assert_eq!(blocked.0,StatusCode::CONFLICT,"{}",blocked.1);
    let skipped = client.call("POST",&format!("investments/{key}/sip/2026-09/status"),json!({"status":"skipped"}),Some("sip-skipped"),Some(2)).await;
    assert_eq!(skipped.0,StatusCode::OK,"{}",skipped.1);
    assert_eq!(skipped.1["sip_occurrences"][0]["transaction_id"],Value::Null);
    let restored = client.call("POST",&format!("investments/{key}/sip/2026-09/status"),json!({"status":"payment_found","transaction_id":debit["id"]}),Some("sip-restored"),Some(3)).await;
    assert_eq!(restored.0,StatusCode::OK,"{}",restored.1);
    let invested = client.call("POST",&format!("investments/{key}/sip/2026-09/process"),json!({"account_id":bank["id"],"transaction_date":"2026-09-15"}),Some("sip-allotted"),Some(4)).await;
    assert_eq!(invested.0,StatusCode::OK,"{}",invested.1);
    assert_eq!(invested.1["records"][0]["contribution"],"500.00");
    assert_eq!(invested.1["records"][0]["linked_transaction_ids"][0],debit["id"]);
    assert_eq!(invested.1["current_value"],Value::Null);
    let duplicate_debits = client.call("GET","transactions?event_type=investment",json!({}),None,None).await;
    assert!(duplicate_debits.1["data"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn investment_initial_principal_and_value_calculate_gain_or_loss() {
    let (client, _) = setup().await;
    let created = client.create("investments", json!({"name":"Index fund","type":"investment","currency":"INR","sip":{"amount":"500.00","day":5,"start_month":"2026-10","status":"active"},"initial_record":{"month":"2026-09","principal":"10000.00","current_value":"11250.00"}})).await;
    assert_eq!(created["net_contributions"], "10000.00");
    assert_eq!(created["current_value"], "11250.00");
    assert_eq!(created["gain_loss"], "1250.00");
    assert_eq!(created["records"][0]["month"], "2026-09");
    assert!(created.get("initial_record").is_none());
    let fetched = client.call("GET", &format!("investments/{}", created["id"].as_str().unwrap()), json!({}), None, None).await;
    assert_eq!(fetched.1["gain_loss"], "1250.00");

    let loss = client.create("investments", json!({"name":"Loss holding","type":"investment","currency":"INR","initial_record":{"month":"2026-10","principal":"500.00","current_value":"450.00"}})).await;
    assert_eq!(loss["gain_loss"], "-50.00");

    let invalid = client.call("POST", "investments", json!({"name":"Invalid","type":"investment","currency":"INR","initial_record":{"month":"2026-10","principal":"0","current_value":"100.00"}}), Some("invalid-initial-value"), None).await;
    assert_eq!(invalid.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn investment_movements_debit_account_without_becoming_expenses() {
    let (client, _) = setup().await;
    let account = client.create("accounts", json!({"name":"Bank","subtype":"bank","currency":"INR","opening_balance":{"amount":"1000.00","as_of":"2026-09-01T00:00:00+05:30"}})).await;
    let account_id = account["id"].as_str().unwrap();
    let holding = client.create("investments", json!({"name":"Index fund","type":"investment","currency":"INR","initial_record":{"month":"2026-09","principal":"200.00","current_value":"205.00","account_id":account_id,"transaction_date":"2026-09-15"}})).await;
    let id = holding["id"].as_str().unwrap();
    let list = client.call("GET", "transactions?event_type=investment", json!({}), None, None).await;
    assert_eq!(list.0, StatusCode::OK, "{}", list.1);
    assert_eq!(list.1["data"][0]["movements"][0]["amount"], "-200.00");
    assert_eq!(list.1["data"][0]["investment_id"], id);
    let summary = client.call("GET", "analytics/summary?from=2026-09-01&to=2026-10-01&scope=personal&currency=INR", json!({}), None, None).await;
    assert_eq!(summary.1["net_spending"], "0.00");
    let balance = client.call("GET", &format!("accounts/{account_id}/balance-at?as_of=2026-09-30T23%3A59%3A00%2B05%3A30"), json!({}), None, None).await;
    assert_eq!(balance.1["amount"], "800.00");
    let corrected = client.call("PUT", &format!("investments/{id}/months/2026-09"), json!({"contribution":"150.00","withdrawal":"0","value":"155.00","account_id":account_id,"transaction_date":"2026-09-15"}), None, Some(holding["revision"].as_i64().unwrap())).await;
    assert_eq!(corrected.0, StatusCode::OK, "{}", corrected.1);
    let list = client.call("GET", "transactions?event_type=investment", json!({}), None, None).await;
    assert_eq!(list.1["data"].as_array().unwrap().len(), 1);
    assert_eq!(list.1["data"][0]["amount"], "150.00");
    let withdrawal = client.call("PUT", &format!("investments/{id}/months/2026-10"), json!({"contribution":"0","withdrawal":"50.00","value":"105.00","account_id":account_id,"transaction_date":"2026-10-12"}), None, Some(corrected.1["revision"].as_i64().unwrap())).await;
    assert_eq!(withdrawal.0, StatusCode::OK, "{}", withdrawal.1);
    let credits = client.call("GET", "transactions?event_type=investment_withdrawal", json!({}), None, None).await;
    assert_eq!(credits.1["data"][0]["movements"][0]["amount"], "50.00");
    let removed = client.call("DELETE", &format!("investments/{id}/months/2026-10"), json!({}), None, Some(withdrawal.1["revision"].as_i64().unwrap())).await;
    assert_eq!(removed.0, StatusCode::NO_CONTENT);
    let credits = client.call("GET", "transactions?event_type=investment_withdrawal", json!({}), None, None).await;
    assert!(credits.1["data"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn linking_an_existing_investment_expense_replaces_the_duplicate_account_movement() {
    let (client, _) = setup().await;
    let bank = client.create("accounts", json!({"name":"Bank","subtype":"bank","currency":"INR","opening_balance":{"amount":"1000.00","as_of":"2026-09-01T00:00:00+05:30"}})).await;
    let category = client.create("categories", json!({"name":"Investment","kind":"expense","tracking_type":"investment"})).await;
    let holding = client.create("investments", json!({"name":"Index fund","type":"investment","currency":"INR","initial_record":{"month":"2026-09","principal":"200.00","current_value":"205.00","account_id":bank["id"],"transaction_date":"2026-09-15"}})).await;
    let generated_id = holding["records"][0]["transaction_ids"][0].as_str().unwrap();
    let entry = client.transaction("expense", "200.00", &bank, &category, "personal").await;
    let balance_path = format!("accounts/{}/balance-at?as_of=2026-09-30T23%3A59%3A00%2B05%3A30", bank["id"].as_str().unwrap());
    assert_eq!(client.call("GET", &balance_path, json!({}), None, None).await.1["amount"], "600.00");
    let holding_id = holding["id"].as_str().unwrap();
    assert_eq!(client.call("GET", &format!("investments/{holding_id}"), json!({}), None, None).await.0, StatusCode::OK);
    assert_eq!(client.call("GET", &format!("transactions/{generated_id}"), json!({}), None, None).await.0, StatusCode::OK);
    assert_eq!(client.call("GET", &format!("transactions/{}", entry["id"].as_str().unwrap()), json!({}), None, None).await.0, StatusCode::OK);
    assert_eq!(client.call("GET", &format!("categories/{}", category["id"].as_str().unwrap()), json!({}), None, None).await.0, StatusCode::OK);
    assert_eq!(entry["allocations"][0]["category_id"], category["id"]);
    let linked = client.call("POST", &format!("investments/{holding_id}/linked-transactions"), json!({"transaction_id":entry["id"],"replace_movement_id":generated_id}), Some("link-investment-expense"), Some(holding["revision"].as_i64().unwrap())).await;
    assert_eq!(linked.0, StatusCode::OK, "{}", linked.1);
    assert_eq!(linked.1["records"][0]["contribution"], "200.00");
    assert_eq!(linked.1["records"][0]["value"], "205.00");
    assert_eq!(linked.1["net_contributions"], "200.00");
    assert_eq!(linked.1["records"][0]["linked_transaction_ids"][0], entry["id"]);
    assert_eq!(client.call("GET", &balance_path, json!({}), None, None).await.1["amount"], "800.00");
    assert_eq!(client.call("GET", &format!("transactions/{generated_id}"), json!({}), None, None).await.1["voided"], true);
    let valued = client.call("PUT", &format!("investments/{holding_id}/months/2026-09"), json!({"contribution":"200.00","withdrawal":"0.00","value":"210.00"}), None, Some(linked.1["revision"].as_i64().unwrap())).await;
    assert_eq!(valued.0, StatusCode::OK, "{}", valued.1);
    assert_eq!(valued.1["records"][0]["linked_transaction_ids"][0], entry["id"]);
    assert_eq!(valued.1["current_value"], "210.00");
    let blocked = client.call("PATCH", &format!("transactions/{}", entry["id"].as_str().unwrap()), json!({"description":"Changed"}), None, Some(entry["revision"].as_i64().unwrap())).await;
    assert_eq!(blocked.0, StatusCode::CONFLICT);
    let unlinked = client.call("DELETE", &format!("investments/{holding_id}/linked-transactions/{}", entry["id"].as_str().unwrap()), json!({}), None, Some(valued.1["revision"].as_i64().unwrap())).await;
    assert_eq!(unlinked.0, StatusCode::OK, "{}", unlinked.1);
    assert_eq!(unlinked.1["records"][0]["contribution"], "0.00");
    assert_eq!(unlinked.1["records"][0]["value"], "210.00");
    assert_eq!(client.call("GET", &balance_path, json!({}), None, None).await.1["amount"], "800.00");
}

#[tokio::test]
async fn investment_refund_links_as_withdrawal_without_changing_current_value() {
    let (client, _) = setup().await;
    let bank = client.account("Bank", "bank").await;
    let category = client.create("categories", json!({"name":"Investment","kind":"expense","tracking_type":"investment"})).await;
    let holding = client.create("investments", json!({"name":"Reserve","type":"emergency_fund","currency":"INR","opening_value":"500.00","opening_month":"2026-09"})).await;
    let mut refund_body = transaction("refund", "50.00", &bank, &category, "personal");
    refund_body["description"] = json!("Returned contribution");
    let refund = client.create("transactions", refund_body).await;
    let linked = client.call("POST", &format!("investments/{}/linked-transactions", holding["id"].as_str().unwrap()), json!({"transaction_id":refund["id"]}), Some("link-refund"), Some(holding["revision"].as_i64().unwrap())).await;
    assert_eq!(linked.0, StatusCode::OK, "{}", linked.1);
    assert_eq!(linked.1["records"][0]["withdrawal"], "50.00");
    assert_eq!(linked.1["net_contributions"], "450.00");
    assert_eq!(linked.1["current_value"], "500.00");
}

#[tokio::test]
async fn one_bank_debit_can_be_split_between_holdings_without_overallocation() {
    let (client, _) = setup().await;
    let bank = client.account("Bank", "bank").await;
    let category = client.create("categories", json!({"name":"Investment","kind":"expense","tracking_type":"investment"})).await;
    let debit = client.create("transactions", transaction("expense", "15000.00", &bank, &category, "personal")).await;
    let a = client.create("investments", json!({"name":"Fund A","type":"investment","currency":"INR"})).await;
    let b = client.create("investments", json!({"name":"Fund B","type":"investment","currency":"INR"})).await;
    let a_path = format!("investments/{}/linked-transactions", a["id"].as_str().unwrap());
    let b_path = format!("investments/{}/linked-transactions", b["id"].as_str().unwrap());
    let first = client.call("POST", &a_path, json!({"transaction_id":debit["id"],"amount":"5000.00"}), Some("split-a"), Some(1)).await;
    assert_eq!(first.0, StatusCode::OK, "{}", first.1);
    let too_much = client.call("POST", &b_path, json!({"transaction_id":debit["id"],"amount":"10001.00"}), Some("split-over"), Some(1)).await;
    assert_eq!(too_much.0, StatusCode::CONFLICT);
    let second = client.call("POST", &b_path, json!({"transaction_id":debit["id"],"amount":"10000.00"}), Some("split-b"), Some(1)).await;
    assert_eq!(second.0, StatusCode::OK, "{}", second.1);
    assert_eq!(first.1["net_contributions"], "5000.00");
    assert_eq!(second.1["net_contributions"], "10000.00");
    assert_eq!(second.1["records"][0]["linked_allocations"][0]["amount"], "10000.00");
    let unlinked = client.call("DELETE", &a_path.replace("linked-transactions", &format!("linked-transactions/{}", debit["id"].as_str().unwrap())), json!({}), None, Some(2)).await;
    assert_eq!(unlinked.0, StatusCode::OK, "{}", unlinked.1);
    assert_eq!(unlinked.1["net_contributions"], "0.00");
}

#[tokio::test]
async fn emergency_fund_additions_move_money_without_expense() {
    let (client, _) = setup().await;
    let bank = client.create("accounts", json!({"name":"Bank","subtype":"bank","currency":"INR","opening_balance":{"amount":"10000.00","as_of":"2026-09-01T00:00:00+05:30"}})).await;
    let fund = client.create("investments", json!({"name":"CC emergency","type":"emergency_fund","currency":"INR"})).await;
    let mut revision = fund["revision"].as_i64().unwrap();
    for (key, amount, value) in [("first-emergency-addition", "2000.00", "2000.00"), ("second-emergency-addition", "1000.00", "3000.00")] {
        let saved = client.call("POST", &format!("investments/{}/contributions", fund["id"].as_str().unwrap()), json!({"amount":amount,"account_id":bank["id"],"transaction_date":"2026-09-10","value":value}), Some(key), Some(revision)).await;
        assert_eq!(saved.0, StatusCode::OK, "{}", saved.1);
        revision = saved.1["revision"].as_i64().unwrap();
        assert_eq!(saved.1["current_value"], value);
    }
    let saved = client.call("GET", &format!("investments/{}", fund["id"].as_str().unwrap()), json!({}), None, None).await.1;
    assert_eq!(saved["records"][0]["contribution"], "3000.00");
    let transactions = client.call("GET", "transactions?event_type=investment", json!({}), None, None).await.1;
    assert_eq!(transactions["data"].as_array().unwrap().len(), 2);
    for entry in transactions["data"].as_array().unwrap() {
        assert_eq!(entry["investment_id"], fund["id"]);
        assert!(entry["allocations"].as_array().unwrap().is_empty());
    }
    let summary = client.call("GET", "analytics/summary?from=2026-09-01&to=2026-10-01&currency=INR", json!({}), None, None).await.1;
    assert_eq!(summary["net_spending"], "0.00");
    let account = client.call("GET", &format!("accounts/{}", bank["id"].as_str().unwrap()), json!({}), None, None).await.1;
    assert_eq!(account["balance"]["amount"], "7000.00");
}

#[tokio::test]
async fn investment_shortcut_adds_separate_contributions_and_stock_holdings() {
    let (client, _) = setup().await;
    let bank=client.create("accounts",json!({"name":"Bank","subtype":"bank","currency":"INR","opening_balance":{"amount":"200.00","as_of":"2026-09-01T00:00:00+05:30"}})).await;
    let fund=client.create("investments",json!({"name":"Index fund","type":"investment","asset_class":"mutual_fund","currency":"INR","initial_record":{"month":"2026-09","principal":"50.00","account_id":bank["id"],"transaction_date":"2026-09-05"}})).await;
    assert_eq!(client.call("GET",&format!("investments/{}",fund["id"].as_str().unwrap()),json!({}),None,None).await.0,StatusCode::OK);
    assert_eq!(fund["current_value"],Value::Null);
    let mut revision=fund["revision"].as_i64().unwrap();
    for (date,amount) in [("2026-09-10","20.00"),("2026-09-20","30.00")] {
        let response=client.call("POST",&format!("investments/{}/contributions",fund["id"].as_str().unwrap()),json!({"amount":amount,"account_id":bank["id"],"transaction_date":date}),Some(&format!("contribution-{date}")),Some(revision)).await;
        assert_eq!(response.0,StatusCode::OK,"{}",response.1);
        revision=response.1["revision"].as_i64().unwrap();
        assert_eq!(response.1["records"][0]["transaction_ids"].as_array().unwrap().len(),if date=="2026-09-10" {2} else {3});
    }
    let holding=client.call("GET",&format!("investments/{}",fund["id"].as_str().unwrap()),json!({}),None,None).await.1;
    assert_eq!(holding["records"][0]["contribution"],"100.00");
    assert_eq!(holding["net_contributions"],"100.00");
    let stock=client.create("investments",json!({"name":"Example shares","type":"investment","asset_class":"stock_market","currency":"INR"})).await;
    assert_eq!(stock["asset_class"],"stock_market");
    let transactions=client.call("GET","transactions?event_type=investment",json!({}),None,None).await.1;
    assert_eq!(transactions["data"].as_array().unwrap().len(),3);
    let summary=client.call("GET","analytics/summary?from=2026-09-01&to=2026-10-01&currency=INR",json!({}),None,None).await.1;
    assert_eq!(summary["net_spending"],"0.00");
    let balance=client.call("GET",&format!("accounts/{}",bank["id"].as_str().unwrap()),json!({}),None,None).await.1;
    assert_eq!(balance["balance"]["amount"],"100.00");
}

#[tokio::test]
async fn correcting_one_investment_movement_preserves_other_dates() {
    let (client, _) = setup().await;
    let bank = client.account("Investment bank", "bank").await;
    let fund = client.create("investments",json!({"name":"Index fund","type":"investment","currency":"INR","initial_record":{"month":"2026-09","principal":"50.00","account_id":bank["id"],"transaction_date":"2026-09-05"}})).await;
    let id = fund["id"].as_str().unwrap();
    let first_id = fund["records"][0]["transaction_ids"][0].as_str().unwrap().to_owned();
    let added = client.call("POST",&format!("investments/{id}/contributions"),json!({"amount":"20.00","account_id":bank["id"],"transaction_date":"2026-09-10"}),Some("extra-contribution"),Some(fund["revision"].as_i64().unwrap())).await;
    assert_eq!(added.0,StatusCode::OK,"{}",added.1);
    let second_id = added.1["records"][0]["transaction_ids"][1].as_str().unwrap().to_owned();
    let valuation = client.call("PUT",&format!("investments/{id}/months/2026-09"),json!({"contribution":"70.00","withdrawal":"0","value":"75.00","account_id":bank["id"],"transaction_date":"2026-09-05"}),None,Some(added.1["revision"].as_i64().unwrap())).await;
    assert_eq!(valuation.0,StatusCode::OK,"{}",valuation.1);
    assert_eq!(valuation.1["records"][0]["transaction_ids"].as_array().unwrap().len(),2);
    let replace = client.call("PUT",&format!("investments/{id}/months/2026-09"),json!({"contribution":"80.00","withdrawal":"0","value":"80.00","account_id":bank["id"],"transaction_date":"2026-09-05"}),None,Some(valuation.1["revision"].as_i64().unwrap())).await;
    assert_eq!(replace.0,StatusCode::CONFLICT);
    let corrected = client.call("PATCH",&format!("investments/{id}/movements/{first_id}"),json!({"amount":"60.00","account_id":bank["id"],"transaction_date":"2026-09-06","effective_at":"2026-09-06T12:30:00+05:30"}),None,Some(valuation.1["revision"].as_i64().unwrap())).await;
    assert_eq!(corrected.0,StatusCode::OK,"{}",corrected.1);
    let first = client.call("GET",&format!("transactions/{first_id}"),json!({}),None,None).await.1;
    assert_eq!(first["effective_date"], "2026-09-06");
    assert_eq!(first["effective_at"], "2026-09-06T12:30:00+05:30");
    let invalid = client.call("PATCH",&format!("investments/{id}/movements/{first_id}"),json!({"amount":"60.00","account_id":bank["id"],"transaction_date":"2026-09-06","effective_at":"2026-09-07T12:30:00+05:30"}),None,corrected.1["revision"].as_i64()).await;
    assert_eq!(invalid.0,StatusCode::BAD_REQUEST);
    assert_eq!(corrected.1["records"][0]["contribution"],"80.00");
    assert_eq!(corrected.1["records"][0]["transaction_ids"].as_array().unwrap().len(),2);
    let second = client.call("GET",&format!("transactions/{second_id}"),json!({}),None,None).await.1;
    assert_eq!(second["effective_date"],"2026-09-10");
    assert_eq!(second["amount"],"20.00");
    let deleted = client.call("DELETE",&format!("investments/{id}/movements/{second_id}"),json!({}),None,Some(corrected.1["revision"].as_i64().unwrap())).await;
    assert_eq!(deleted.0,StatusCode::OK,"{}",deleted.1);
    assert_eq!(deleted.1["records"][0]["contribution"],"60.00");
    assert_eq!(deleted.1["records"][0]["transaction_ids"].as_array().unwrap().len(),1);
}

#[tokio::test]
async fn opening_portfolio_value_is_baseline_and_sip_is_processed_once() {
    let (client, _) = setup().await;
    let bank = client.create("accounts", json!({"name":"Bank","subtype":"bank","currency":"INR","opening_balance":{"amount":"2000.00","as_of":"2026-10-01T00:00:00+05:30"}})).await;
    let holding = client.create("investments", json!({"name":"Existing fund","type":"investment","currency":"INR","opening_value":"1000.00","opening_month":"2026-10","sip":{"amount":"100.00","day":12,"start_month":"2026-10","status":"active"}})).await;
    assert_eq!(holding["current_value"], "1000.00");
    assert_eq!(holding["gain_loss"], "0.00");
    assert_eq!(holding["net_contributions"], "1000.00");
    let id = holding["id"].as_str().unwrap();
    let path = format!("investments/{id}/sip/2026-10/process");
    let processed = client.call("POST", &path, json!({"account_id":bank["id"],"transaction_date":"2026-10-12"}), Some("process-october-sip"), Some(holding["revision"].as_i64().unwrap())).await;
    assert_eq!(processed.0, StatusCode::OK, "{}", processed.1);
    assert_eq!(processed.1["records"][0]["contribution"], "100.00");
    assert_eq!(processed.1["records"][0]["value"], Value::Null);
    assert_eq!(processed.1["net_contributions"], "1100.00");
    assert_eq!(processed.1["gain_loss"], Value::Null);
    let repeat = client.call("POST", &path, json!({"account_id":bank["id"],"transaction_date":"2026-10-12"}), Some("another-process-attempt"), Some(processed.1["revision"].as_i64().unwrap())).await;
    assert_eq!(repeat.0, StatusCode::CONFLICT);
    let entries = client.call("GET", "transactions?event_type=investment", json!({}), None, None).await;
    assert_eq!(entries.1["data"].as_array().unwrap().len(), 1);
    assert_eq!(entries.1["data"][0]["amount"], "100.00");
    let balance = client.call("GET", &format!("accounts/{}/balance-at?as_of=2026-10-31T23%3A59%3A00%2B05%3A30", bank["id"].as_str().unwrap()), json!({}), None, None).await;
    assert_eq!(balance.1["amount"], "1900.00");
    let summary = client.call("GET", "analytics/summary?from=2026-10-01&to=2026-11-01&scope=personal&currency=INR", json!({}), None, None).await;
    assert_eq!(summary.1["net_spending"], "0.00");
    let valued = client.call("PUT", &format!("investments/{id}/months/2026-10"), json!({"contribution":"100.00","withdrawal":"0","value":"1120.00","account_id":bank["id"],"transaction_date":"2026-10-12"}), None, Some(processed.1["revision"].as_i64().unwrap())).await;
    assert_eq!(valued.0, StatusCode::OK, "{}", valued.1);
    assert_eq!(valued.1["gain_loss"], "20.00");
    assert_eq!(valued.1["records"][0]["sip_processed"], true);
    let entries = client.call("GET", "transactions?event_type=investment", json!({}), None, None).await;
    assert_eq!(entries.1["data"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn existing_valuation_can_gain_an_opening_baseline_without_an_account_debit() {
    let (client, _) = setup().await;
    let holding = client.create("investments", json!({"name":"Old portfolio","type":"investment","currency":"INR"})).await;
    let id = holding["id"].as_str().unwrap();
    let valued = client.call("PUT", &format!("investments/{id}/months/2026-10"), json!({"contribution":"0","withdrawal":"0","value":"750.00"}), None, Some(1)).await;
    assert_eq!(valued.1["gain_loss"], Value::Null);
    assert_eq!(valued.1["performance_coverage"], "unknown_starting_basis");
    let fixed = client.call("PATCH", &format!("investments/{id}"), json!({"opening_value":"750.00","opening_month":"2026-10"}), None, Some(valued.1["revision"].as_i64().unwrap())).await;
    assert_eq!(fixed.0, StatusCode::OK, "{}", fixed.1);
    assert_eq!(fixed.1["gain_loss"], "0.00");
    assert_eq!(fixed.1["current_value"], "750.00");
    let entries = client.call("GET", "transactions?event_type=investment", json!({}), None, None).await;
    assert!(entries.1["data"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn processing_sip_after_monthly_valuation_requires_updated_value() {
    let (client, _) = setup().await;
    let bank = client.account("Bank", "bank").await;
    let holding = client.create("investments", json!({"name":"Fund","type":"investment","currency":"INR","opening_value":"1000.00","opening_month":"2026-10","sip":{"amount":"100.00","day":12,"start_month":"2026-10","status":"active"}})).await;
    let id = holding["id"].as_str().unwrap();
    let valuation = client.call("PUT", &format!("investments/{id}/months/2026-10"), json!({"contribution":"0","withdrawal":"0","value":"1010.00"}), None, Some(1)).await;
    assert_eq!(valuation.0, StatusCode::OK, "{}", valuation.1);
    let path = format!("investments/{id}/sip/2026-10/process");
    let missing = client.call("POST", &path, json!({"account_id":bank["id"]}), Some("sip-needs-value"), Some(valuation.1["revision"].as_i64().unwrap())).await;
    assert_eq!(missing.0, StatusCode::BAD_REQUEST);
    let processed = client.call("POST", &path, json!({"account_id":bank["id"],"value":"1110.00"}), Some("sip-updated-value"), Some(valuation.1["revision"].as_i64().unwrap())).await;
    assert_eq!(processed.0, StatusCode::OK, "{}", processed.1);
    assert_eq!(processed.1["gain_loss"], "10.00");
}

#[tokio::test]
async fn split_paid_by_another_person_records_only_my_payable() {
    let (client, _) = setup().await;
    let split=client.create("settle-ups/splits",json!({"description":"Trip","date":"2026-10-08","currency":"INR","total":"1200.00","my_share":"400.00","paid_by":"Alex","shares":[{"person":"Alex","amount":"500.00"},{"person":"Sam","amount":"300.00"}]})).await;
    assert_eq!(split["obligations"].as_array().unwrap().len(), 1);
    assert_eq!(split["obligations"][0]["person"], "Alex");
    assert_eq!(split["obligations"][0]["direction"], "i_owe");
    assert_eq!(split["obligations"][0]["remaining"], "400.00");
}

#[tokio::test]
async fn deleting_a_split_hides_every_obligation_and_keeps_the_expense() {
    let (client, pool) = setup().await;
    let account = client.account("Bank", "bank").await;
    let category = client.category("Meals", "expense").await;
    let expense = client
        .transaction("expense", "90.00", &account, &category, "personal")
        .await;
    let body = json!({"description":"Dinner","date":"2026-10-08","currency":"INR","total":"90.00","my_share":"30.00","transaction_id":expense["id"],"shares":[{"person":"Alex","amount":"25.00"},{"person":"Sam","amount":"35.00"}]});
    let split = client.create("settle-ups/splits", body.clone()).await;
    let anchor = split["obligations"][0]["id"].as_str().unwrap();
    let stale = client
        .call(
            "DELETE",
            &format!("settle-ups/{anchor}"),
            json!({}),
            None,
            Some(99),
        )
        .await;
    assert_eq!(stale.0, StatusCode::CONFLICT);
    let removed = client
        .call(
            "DELETE",
            &format!("settle-ups/{anchor}"),
            json!({}),
            None,
            Some(1),
        )
        .await;
    assert_eq!(removed.0, StatusCode::NO_CONTENT);
    let list = client
        .call("GET", "settle-ups", json!({}), None, None)
        .await
        .1;
    assert!(list["data"].as_array().unwrap().is_empty());
    let missing = client
        .call(
            "GET",
            &format!("settle-ups/{anchor}"),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(missing.0, StatusCode::NOT_FOUND);
    let ledger = client
        .call("GET", "transactions", json!({}), None, None)
        .await
        .1;
    assert_eq!(ledger["data"].as_array().unwrap().len(), 1);
    client.create("settle-ups/splits", body).await;
    let audit_count:i64=sqlx::query_scalar("SELECT count(*) FROM audit_events WHERE action='delete' AND resource_id IN (SELECT id FROM resources WHERE kind='settlement_obligations')").fetch_one(&pool).await.unwrap();
    assert_eq!(audit_count, 2);
}

#[tokio::test]
async fn investment_month_and_holding_deletion_recalculate_and_hide() {
    let (client, pool) = setup().await;
    let investment = client
        .create(
            "investments",
            json!({"name":"Fund","type":"investment","currency":"INR"}),
        )
        .await;
    let key = investment["id"].as_str().unwrap();
    let september = client
        .call(
            "PUT",
            &format!("investments/{key}/months/2026-09"),
            json!({"contribution":"1000.00","withdrawal":"0","value":"1010.00"}),
            None,
            Some(1),
        )
        .await;
    assert_eq!(september.0, StatusCode::OK);
    let october = client
        .call(
            "PUT",
            &format!("investments/{key}/months/2026-10"),
            json!({"contribution":"0","withdrawal":"100.00","value":"920.00"}),
            None,
            Some(2),
        )
        .await;
    assert_eq!(october.0, StatusCode::OK);
    let invalid = client
        .call(
            "DELETE",
            &format!("investments/{key}/months/2026-09"),
            json!({}),
            None,
            Some(3),
        )
        .await;
    assert_eq!(invalid.0, StatusCode::BAD_REQUEST);
    let removed = client
        .call(
            "DELETE",
            &format!("investments/{key}/months/2026-10"),
            json!({}),
            None,
            Some(3),
        )
        .await;
    assert_eq!(removed.0, StatusCode::NO_CONTENT);
    let detail = client
        .call("GET", &format!("investments/{key}"), json!({}), None, None)
        .await
        .1;
    assert_eq!(detail["records"].as_array().unwrap().len(), 1);
    assert_eq!(detail["gain_loss"], "10.00");
    let deleted = client
        .call(
            "DELETE",
            &format!("investments/{key}"),
            json!({}),
            None,
            Some(4),
        )
        .await;
    assert_eq!(deleted.0, StatusCode::CONFLICT);
    let archived = client.call("POST", &format!("investments/{key}/archive"), json!({}), Some("archive-after-month-delete"), Some(4)).await;
    assert_eq!(archived.0, StatusCode::OK, "{}", archived.1);
    assert_eq!(archived.1["archived"], true);
    assert_eq!(archived.1["records"].as_array().unwrap().len(), 1);
    let audit_count:i64=sqlx::query_scalar("SELECT count(*) FROM audit_events WHERE resource_id=? AND action IN ('monthly_valuation_removed','investment_archived')").bind(key).fetch_one(&pool).await.unwrap();
    assert_eq!(audit_count, 2);
}

#[tokio::test]
async fn monthly_reset_clears_selected_activity_and_allows_reimport() {
    let (client, pool) = setup().await;
    let bank = client.account("Reset bank", "bank").await;
    let food = client.category("Reset food", "expense").await;
    let first = client
        .transaction("expense", "120.00", &bank, &food, "personal")
        .await;
    for date in ["2026-10-15", "2026-11-15"] {
        let mut entry = transaction("expense", "7.00", &bank, &food, "personal");
        entry["effective_date"] = json!(date);
        client.create("transactions", entry).await;
    }
    bank_evidence(&client, &bank).await;
    let session = client
        .create(
            "reconciliation/sessions",
            json!({"account_id":bank["id"],"month":"2026-09"}),
        )
        .await;
    let matched = client
        .call(
            "POST",
            &format!(
                "reconciliation/sessions/{}/auto-match",
                session["id"].as_str().unwrap()
            ),
            json!({}),
            Some("reset-match"),
            Some(1),
        )
        .await;
    assert_eq!(matched.0, StatusCode::OK, "{}", matched.1);
    assert_eq!(matched.1["matched_count"], 1);
    for month in ["2026-09", "2026-10", "2026-11"] {
        client.create("budgets", json!({"name":"Reset budget","month":month,"scope":"personal","currency":"INR","expected_income":"100.00","lines":[{"category_id":food["id"],"amount":"50.00"}]})).await;
    }
    // UTC September, but October in the account's household timezone: must survive.
    let check_path = format!("accounts/{}/balance-checks", bank["id"].as_str().unwrap());
    for (index, (key, at)) in [
        ("sept-check", "2026-09-30T23:30:00+05:30"),
        ("oct-check", "2026-10-01T01:30:00+05:30"),
    ]
    .into_iter()
    .enumerate()
    {
        let check = client
            .call(
                "POST",
                &check_path,
                json!({"amount":"100.00","basis":"posted","as_of":at,"timezone":"Asia/Kolkata"}),
                Some(key),
                Some(index as i64 + 1),
            )
            .await;
        assert_eq!(check.0, StatusCode::CREATED, "{}", check.1);
    }
    let body = json!({"months":["2026-11","2026-09","2026-09"]});
    let preview = client
        .call(
            "POST",
            "data/reset-preview",
            body.clone(),
            Some("reset-preview"),
            None,
        )
        .await;
    assert_eq!(preview.0, StatusCode::OK, "{}", preview.1);
    assert_eq!(preview.1["months"], json!(["2026-09", "2026-11"]));
    assert_eq!(preview.1["counts"]["transactions"], 2);
    assert_eq!(preview.1["counts"]["balance_checks"], 1);
    assert_eq!(preview.1["counts"]["budgets"], 2);
    assert_eq!(preview.1["counts"]["statement_entries"], 2);
    let apply = json!({"months":body["months"],"preview_token":preview.1["preview_token"],"confirmation":"RESET"});
    let reset = client
        .call(
            "POST",
            "data/reset",
            apply.clone(),
            Some("reset-apply"),
            None,
        )
        .await;
    assert_eq!(reset.0, StatusCode::OK, "{}", reset.1);
    let replay = client
        .call("POST", "data/reset", apply, Some("reset-apply"), None)
        .await;
    assert_eq!(reset.1, replay.1);
    let transactions = client
        .call("GET", "transactions", json!({}), None, None)
        .await
        .1;
    assert_eq!(transactions["data"].as_array().unwrap().len(), 1);
    assert_eq!(transactions["data"][0]["effective_date"], "2026-10-15");
    let budgets = client.call("GET", "budgets", json!({}), None, None).await.1;
    assert_eq!(budgets["data"].as_array().unwrap().len(), 1);
    assert_eq!(budgets["data"][0]["month"], "2026-10");
    let checks = client
        .call("GET", &check_path, json!({}), None, None)
        .await
        .1;
    assert_eq!(
        checks["data"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["voided"] != true)
            .count(),
        1
    );
    for table in [
        "bank_observations",
        "reconciliation_links",
        "import_occurrences",
        "import_rows",
    ] {
        let count: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 0, "{table}");
    }
    let files: i64 = sqlx::query_scalar("SELECT count(*) FROM source_files")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(files, 1);
    let history = client
        .call(
            "GET",
            &format!("transactions/{}/revisions", first["id"].as_str().unwrap()),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(history.0, StatusCode::OK);
    assert!(
        history.1["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["action"] == "monthly_data_reset")
    );
    let sessions = client
        .call("GET", "reconciliation/sessions", json!({}), None, None)
        .await
        .1;
    assert!(sessions["data"].as_array().unwrap().is_empty());
    let statements = client
        .call(
            "GET",
            &format!("accounts/{}/statement-months", bank["id"].as_str().unwrap()),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert!(statements["data"].as_array().unwrap().is_empty());
    bank_evidence(&client, &bank).await;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM bank_observations")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 2);
    client
        .create(
            "reconciliation/sessions",
            json!({"account_id":bank["id"],"month":"2026-09"}),
        )
        .await;
}

#[tokio::test]
async fn monthly_reset_validates_confirmation_freshness_and_private_access() {
    let (owner, pool) = setup().await;
    let (member, _) = partner(&owner).await;
    let own = owner.account("Own", "cash").await;
    let private = member.account("Private", "cash").await;
    let food = owner.category("Food", "expense").await;
    owner
        .transaction("expense", "10.00", &own, &food, "personal")
        .await;
    let private_tx = member
        .transaction("expense", "20.00", &private, &food, "personal")
        .await;
    for months in [
        json!([]),
        json!(["2026-13"]),
        json!(["2026-9"]),
        json!(["€éxx"]),
        json!(vec!["2026-09"; 25]),
    ] {
        assert_eq!(
            owner
                .call(
                    "POST",
                    "data/reset-preview",
                    json!({"months":months}),
                    Some(&uuid::Uuid::new_v4().to_string()),
                    None
                )
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
    }
    let body = json!({"months":["2026-09"]});
    assert_eq!(
        member
            .call(
                "POST",
                "data/reset-preview",
                body.clone(),
                Some("member-reset"),
                None
            )
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let preview = owner
        .call("POST", "data/reset-preview", body.clone(), Some("p1"), None)
        .await
        .1;
    assert_eq!(preview["counts"]["transactions"], 1);
    let apply = json!({"months":body["months"],"preview_token":preview["preview_token"],"confirmation":"RESET"});
    let mut bad = apply.clone();
    bad["confirmation"] = json!("yes");
    assert_eq!(
        owner
            .call("POST", "data/reset", bad, Some("bad-confirm"), None)
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    owner
        .transaction("expense", "5.00", &own, &food, "personal")
        .await;
    assert_eq!(
        owner
            .call("POST", "data/reset", apply, Some("stale-reset"), None)
            .await
            .0,
        StatusCode::CONFLICT
    );
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM resources WHERE kind='transactions' AND json_extract(document,'$.voided') IS NOT 1").fetch_one(&pool).await.unwrap();
    assert_eq!(count, 3);
    let preview = owner
        .call("POST", "data/reset-preview", body.clone(), Some("p2"), None)
        .await
        .1;
    let reset=owner.call("POST","data/reset",json!({"months":body["months"],"preview_token":preview["preview_token"],"confirmation":"RESET"}),Some("apply2"),None).await;
    assert_eq!(reset.0, StatusCode::OK, "{}", reset.1);
    let remaining = member
        .call("GET", "transactions", json!({}), None, None)
        .await
        .1;
    assert_eq!(remaining["data"].as_array().unwrap().len(), 1);
    assert_eq!(remaining["data"][0]["id"], private_tx["id"]);
}

#[tokio::test]
async fn monthly_reset_blocks_closed_sessions_and_rolls_back_on_failure() {
    let (client, pool) = setup().await;
    let bank = client.account("Bank", "bank").await;
    let food = client.category("Food", "expense").await;
    let entry = client
        .transaction("expense", "10.00", &bank, &food, "personal")
        .await;
    client.create("budgets",json!({"month":"2026-09","scope":"personal","currency":"INR","expected_income":"100.00","lines":[]})).await;
    let session = client
        .create(
            "reconciliation/sessions",
            json!({"account_id":bank["id"],"month":"2026-09"}),
        )
        .await;
    sqlx::query("UPDATE resources SET document=json_set(document,'$.state','closed') WHERE id=?")
        .bind(session["id"].as_str().unwrap())
        .execute(&pool)
        .await
        .unwrap();
    let months = json!({"months":["2026-09"]});
    assert_eq!(
        client
            .call(
                "POST",
                "data/reset-preview",
                months.clone(),
                Some("closed-preview"),
                None
            )
            .await
            .0,
        StatusCode::CONFLICT
    );
    sqlx::query("UPDATE resources SET document=json_set(document,'$.state','open') WHERE id=?")
        .bind(session["id"].as_str().unwrap())
        .execute(&pool)
        .await
        .unwrap();
    let preview = client
        .call(
            "POST",
            "data/reset-preview",
            months.clone(),
            Some("open-preview"),
            None,
        )
        .await;
    assert_eq!(preview.0, StatusCode::OK);
    // Inject a late storage failure, after ledger entries have been voided.
    sqlx::query("CREATE TRIGGER fail_reset BEFORE DELETE ON resources WHEN OLD.kind='budgets' BEGIN SELECT RAISE(ABORT,'synthetic failure'); END").execute(&pool).await.unwrap();
    let request = json!({"months":months["months"],"preview_token":preview.1["preview_token"],"confirmation":"RESET"});
    assert_eq!(
        client
            .call(
                "POST",
                "data/reset",
                request.clone(),
                Some("atomic-reset"),
                None
            )
            .await
            .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    let unchanged = client
        .call(
            "GET",
            &format!("transactions/{}", entry["id"].as_str().unwrap()),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(unchanged["voided"], false);
    assert_eq!(unchanged["revision"], entry["revision"]);
    let audits: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_events WHERE action='monthly_data_reset'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(audits, 0);
    sqlx::query("DROP TRIGGER fail_reset")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        client
            .call("POST", "data/reset", request, Some("atomic-reset"), None)
            .await
            .0,
        StatusCode::OK
    );
}

#[derive(Clone)]
struct Client {
    app: Router,
    cookie: String,
    csrf: String,
}
impl Client {
    async fn call(
        &self,
        method: &str,
        path: &str,
        body: Value,
        key: Option<&str>,
        revision: Option<i64>,
    ) -> (StatusCode, Value, HeaderMap) {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/api/v1/{path}"))
            .header("content-type", "application/json")
            .header("x-request-id", "integration-test");
        if !self.cookie.is_empty() {
            req = req
                .header("cookie", &self.cookie)
                .header("x-csrf-token", &self.csrf);
        }
        if let Some(k) = key {
            req = req.header("idempotency-key", k);
        }
        if let Some(r) = revision {
            req = req.header("if-match", r.to_string());
        }
        let response = self
            .app
            .clone()
            .oneshot(req.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        assert_eq!(headers["cache-control"], if (path.starts_with("widgets/spending") || path.starts_with("widgets/accounts") || path.starts_with("widgets/expense-calendar") || path.starts_with("widgets/cash-surplus")) && status == StatusCode::OK { "private, max-age=300" } else { "no-store" });
        assert_eq!(headers["x-request-id"], "integration-test");
        (status, value, headers)
    }
    async fn create(&self, kind: &str, v: Value) -> Value {
        let (status, body, _) = self
            .call(
                "POST",
                kind,
                v,
                Some(&uuid::Uuid::new_v4().to_string()),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        body
    }
    async fn account(&self, name: &str, subtype: &str) -> Value {
        self.create(
            "accounts",
            json!({"name":name,"subtype":subtype,"currency":"INR"}),
        )
        .await
    }
    async fn category(&self, name: &str, kind: &str) -> Value {
        self.create("categories", json!({"name":name,"kind":kind}))
            .await
    }
    async fn transaction(
        &self,
        kind: &str,
        amount: &str,
        account: &Value,
        category: &Value,
        scope: &str,
    ) -> Value {
        self.create(
            "transactions",
            transaction(kind, amount, account, category, scope),
        )
        .await
    }
}
fn setup_body() -> Value {
    json!({"owner":{"name":"Owner","email":"owner@example.test","password":"synthetic-password-123"},"household":{"name":"Home","timezone":"Asia/Kolkata","base_currency":"INR"}})
}
async fn setup() -> (Client, sqlx::SqlitePool) {
    let pool = connect("sqlite::memory:").await.unwrap();
    let mut client = Client {
        app: router(
            AppState {
                pool: pool.clone(),
                secure_cookies: true,
            },
            Path::new("../web"),
        ),
        cookie: String::new(),
        csrf: String::new(),
    };
    let (status, body, headers) = client
        .call(
            "POST",
            "auth/bootstrap",
            setup_body(),
            Some("bootstrap"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let cookie = headers["set-cookie"].to_str().unwrap();
    for flag in ["HttpOnly", "Secure", "SameSite=Lax"] {
        assert!(cookie.contains(flag));
    }
    client.cookie = cookie.split(';').next().unwrap().into();
    client.csrf = body["csrf_token"].as_str().unwrap().into();
    (client, pool)
}

#[tokio::test]
async fn opted_in_http_bootstrap_uses_a_non_secure_session_cookie() {
    let pool = connect("sqlite::memory:").await.unwrap();
    let mut client = Client {
        app: router(
            AppState {
                pool,
                secure_cookies: false,
            },
            Path::new("../web"),
        ),
        cookie: String::new(),
        csrf: String::new(),
    };
    let (status, mode, _) = client
        .call("GET", "auth/bootstrap-status", json!({}), None, None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(mode["required"], true);
    assert_eq!(mode["requires_https"], false);

    let (status, body, headers) = client
        .call(
            "POST",
            "auth/bootstrap",
            setup_body(),
            Some("http-bootstrap"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let cookie = headers["set-cookie"].to_str().unwrap();
    assert!(cookie.contains("HttpOnly"));
    assert!(cookie.contains("SameSite=Lax"));
    assert!(!cookie.contains("; Secure"));
    client.cookie = cookie.split(';').next().unwrap().into();
    client.csrf = body["csrf_token"].as_str().unwrap().into();
    assert_eq!(
        client.call("GET", "me", json!({}), None, None).await.0,
        StatusCode::OK
    );
}
fn transaction(kind: &str, amount: &str, account: &Value, category: &Value, scope: &str) -> Value {
    json!({"event_type":kind,"amount":amount,"currency":"INR","effective_date":"2026-09-15","description":"Synthetic entry","allocations":[{"category_id":category["id"],"amount":amount,"scope":scope}],"movements":[{"account_id":account["id"],"amount":if kind=="expense"{format!("-{amount}")}else{amount.to_owned()}}]})
}

#[tokio::test]
async fn authentication_rotation_csrf_and_error_contract() {
    let (client, pool) = setup().await;
    let bootstrap_status = client
        .call("GET", "auth/bootstrap-status", json!({}), None, None)
        .await
        .1;
    assert_eq!(bootstrap_status["required"], false);
    assert_eq!(bootstrap_status["requires_https"], true);
    assert_eq!(
        client
            .call(
                "POST",
                "auth/bootstrap",
                setup_body(),
                Some("second-bootstrap"),
                None
            )
            .await
            .0,
        StatusCode::CONFLICT
    );
    let mut no_csrf = client.clone();
    no_csrf.csrf.clear();
    assert_eq!(
        no_csrf
            .call("POST", "accounts", json!({}), Some("csrf"), None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let (status, error, headers) = client
        .call("GET", "does-not-exist", json!({}), None, None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(error["error"]["code"], "not_found");
    assert_eq!(error["request_id"], "integration-test");
    assert_eq!(headers["content-type"], "application/json; charset=utf-8");
    let (status, body, headers) = client
        .call(
            "POST",
            "auth/login",
            json!({"email":"owner@example.test","password":"synthetic-password-123"}),
            None,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_ne!(body["csrf_token"], client.csrf);
    assert_ne!(
        headers["set-cookie"]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap(),
        client.cookie
    );
    assert_eq!(
        client.call("GET", "me", json!({}), None, None).await.0,
        StatusCode::UNAUTHORIZED
    );
    let stored: String = sqlx::query_scalar("SELECT token_hash FROM sessions LIMIT 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!headers["set-cookie"].to_str().unwrap().contains(&stored));
}

#[tokio::test]
async fn idempotency_atomic_revisions_and_concurrent_edits() {
    let (client, pool) = setup().await;
    let account = client.account("Bank", "bank").await;
    let category = client.category("Food", "expense").await;
    let input = transaction("expense", "1250.00", &account, &category, "personal");
    let a = client
        .call(
            "POST",
            "transactions",
            input.clone(),
            Some("purchase"),
            None,
        )
        .await;
    let b = client
        .call(
            "POST",
            "transactions",
            input.clone(),
            Some("purchase"),
            None,
        )
        .await;
    assert_eq!(a.0, StatusCode::CREATED);
    assert_eq!(a.1, b.1);
    let mut different = input.clone();
    different["description"] = json!("Changed");
    let conflict = client
        .call("POST", "transactions", different, Some("purchase"), None)
        .await;
    assert_eq!(conflict.1["error"]["code"], "idempotency_key_reused");
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM resources WHERE kind='transactions'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
    let path = format!("transactions/{}", a.1["id"].as_str().unwrap());
    let (left, right) = tokio::join!(
        client.call(
            "PATCH",
            &path,
            json!({"description":"First"}),
            None,
            Some(1)
        ),
        client.call(
            "PATCH",
            &path,
            json!({"description":"Second"}),
            None,
            Some(1)
        )
    );
    assert!(
        (left.0 == StatusCode::OK && right.0 == StatusCode::CONFLICT)
            || (right.0 == StatusCode::OK && left.0 == StatusCode::CONFLICT)
    );
    let conflict = if left.0 == StatusCode::CONFLICT {
        left
    } else {
        right
    };
    assert_eq!(conflict.1["error"]["current_revision"], 2);
    let history = client
        .call("GET", &format!("{path}/revisions"), json!({}), None, None)
        .await
        .1;
    assert_eq!(history["data"].as_array().unwrap().len(), 2);
    let void = client
        .call(
            "POST",
            &format!("{path}/void"),
            json!({"reason":"mistake"}),
            Some("void"),
            Some(2),
        )
        .await;
    assert_eq!(void.0, StatusCode::OK);
    assert_eq!(void.1["revision"], 3);
    assert!(
        client
            .call("GET", "transactions", json!({}), None, None)
            .await
            .1["data"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        client.call("GET", &path, json!({}), None, None).await.1["voided"],
        true
    );
}

#[tokio::test]
async fn ledger_validation_and_failed_writes_rollback() {
    let (client, pool) = setup().await;
    let bank = client.account("Bank", "bank").await;
    let card = client.account("Card", "credit_card").await;
    let category = client.category("Food", "expense").await;
    let mut bad = transaction("expense", "20.00", &bank, &category, "personal");
    bad["allocations"][0]["amount"] = json!("19.00");
    assert_eq!(
        client
            .call("POST", "transactions", bad, Some("bad"), None)
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM resources WHERE kind='transactions'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
    let expense = client
        .transaction("expense", "20.00", &bank, &category, "personal")
        .await;
    let path = format!("transactions/{}", expense["id"].as_str().unwrap());
    let convert = json!({"event_type":"transfer","allocations":[],"movements":[{"account_id":bank["id"],"amount":"-20.00"},{"account_id":card["id"],"amount":"20.00"}]});
    let response = client
        .call("PATCH", &path, convert.clone(), None, Some(1))
        .await;
    assert_eq!(response.0, StatusCode::OK, "{}", response.1);
    let mut same = convert;
    same["movements"][1]["account_id"] = bank["id"].clone();
    assert_eq!(
        client.call("PATCH", &path, same, None, Some(2)).await.0,
        StatusCode::BAD_REQUEST
    );
    let report = client
        .call(
            "GET",
            "analytics/summary?from=2026-09-01&to=2026-10-01",
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(report["net_spending"], "0.00");
    assert_eq!(report["transfer_volume"], "20.00");
    let change = client
        .call(
            "PATCH",
            &format!("accounts/{}", bank["id"].as_str().unwrap()),
            json!({"currency":"USD"}),
            None,
            Some(1),
        )
        .await;
    assert_eq!(change.0, StatusCode::CONFLICT);
}

#[tokio::test]
async fn transaction_edit_and_delete_keep_revision_history() {
    let (client, _) = setup().await;
    let bank = client.account("Bank", "bank").await;
    let food = client.category("Food", "expense").await;
    let mut body = transaction("expense", "10.00", &bank, &food, "personal");
    body["effective_at"] = json!("2026-09-15T10:00:00+05:30");
    let created = client.create("transactions", body).await;
    let path = format!("transactions/{}", created["id"].as_str().unwrap());
    let edited = client.call("PATCH",&path,json!({"description":"Corrected","effective_date":"2026-09-16","effective_at":null,"amount":"12.00","movements":[{"account_id":bank["id"],"amount":"-12.00"}],"allocations":[{"category_id":food["id"],"amount":"12.00","scope":"personal"}]}),None,Some(1)).await;
    assert_eq!(edited.0, StatusCode::OK, "{}", edited.1);
    assert_eq!(edited.1["revision"], 2);
    assert_eq!(edited.1["effective_date"], "2026-09-16");
    assert!(edited.1.get("effective_at").is_none());
    let deleted = client
        .call(
            "DELETE",
            &path,
            json!({"reason":"Entered by mistake"}),
            None,
            Some(2),
        )
        .await;
    assert_eq!(deleted.0, StatusCode::NO_CONTENT, "{}", deleted.1);
    assert!(
        client
            .call("GET", "transactions", json!({}), None, None)
            .await
            .1["data"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let revisions = client
        .call("GET", &format!("{path}/revisions"), json!({}), None, None)
        .await;
    assert_eq!(revisions.0, StatusCode::OK, "{}", revisions.1);
    assert!(
        revisions.1["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["action"] == "void")
    );
}

#[tokio::test]
async fn transaction_type_can_change_from_expense_to_transfer_and_income() {
    let (client, _) = setup().await;
    let bank = client.account("Bank", "bank").await;
    let cash = client.account("Cash", "cash").await;
    let food = client.category("Food", "expense").await;
    let salary = client.category("Salary", "income").await;
    let created = client.create("transactions", transaction("expense", "10.00", &bank, &food, "personal")).await;
    let path = format!("transactions/{}", created["id"].as_str().unwrap());
    let transferred = client.call("PATCH", &path, json!({"event_type":"transfer","movements":[{"account_id":bank["id"],"amount":"-10.00"},{"account_id":cash["id"],"amount":"10.00"}],"allocations":[]}), None, Some(1)).await;
    assert_eq!(transferred.0, StatusCode::OK, "{}", transferred.1);
    assert_eq!(transferred.1["event_type"], "transfer");
    assert!(transferred.1.get("paid_by_user_id").is_none());
    let income = client.call("PATCH", &path, json!({"event_type":"income","movements":[{"account_id":cash["id"],"amount":"10.00"}],"allocations":[{"category_id":salary["id"],"amount":"10.00","scope":"personal"}]}), None, Some(2)).await;
    assert_eq!(income.0, StatusCode::OK, "{}", income.1);
    assert_eq!(income.1["event_type"], "income");
    let summary = client.call("GET", "analytics/summary?from=2026-09-01&to=2026-10-01", json!({}), None, None).await;
    assert_eq!(summary.1["income"], "10.00");
    assert_eq!(summary.1["net_spending"], "0.00");
    let revisions = client.call("GET", &format!("{path}/revisions"), json!({}), None, None).await;
    assert_eq!(revisions.1["data"].as_array().unwrap().len(), 3);
}

#[tokio::test]
async fn historical_transaction_can_be_corrected_after_category_and_account_archive() {
    let (client, _) = setup().await;
    let bank = client.account("Old bank", "bank").await;
    let food = client.category("Old food", "expense").await;
    let created = client.create("transactions", transaction("expense", "10.00", &bank, &food, "personal")).await;
    let category_path = format!("categories/{}/archive", food["id"].as_str().unwrap());
    assert_eq!(client.call("POST", &category_path, json!({}), Some("archive-old-category"), Some(1)).await.0, StatusCode::OK);
    let account_path = format!("accounts/{}", bank["id"].as_str().unwrap());
    assert_eq!(client.call("PATCH", &account_path, json!({"active":false}), None, Some(1)).await.0, StatusCode::OK);
    let path = format!("transactions/{}", created["id"].as_str().unwrap());
    let updated = client.call("PATCH", &path, json!({"description":"Corrected old entry"}), None, Some(1)).await;
    assert_eq!(updated.0, StatusCode::OK, "{}", updated.1);
    assert_eq!(updated.1["description"], "Corrected old entry");
}

async fn partner(owner: &Client) -> (Client, Value) {
    let me = owner.call("GET", "me", json!({}), None, None).await.1;
    let token = finwise_api::auth::token();
    let path = format!(
        "households/{}/invites",
        me["household"]["id"].as_str().unwrap()
    );
    owner
        .create(
            &path,
            json!({"email":"partner@example.test","role":"member","token":token}),
        )
        .await;
    let mut client = Client {
        app: owner.app.clone(),
        cookie: String::new(),
        csrf: String::new(),
    };
    let (status,membership,headers)=client.call("POST",&format!("invites/{token}/accept"),json!({"email":"partner@example.test","name":"Partner","password":"synthetic-partner-123"}),Some("accept-invite"),None).await;
    assert_eq!(status, StatusCode::OK, "{membership}");
    client.cookie = headers["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .into();
    client.csrf = client
        .call("GET", "auth/csrf", json!({}), None, None)
        .await
        .1["csrf_token"]
        .as_str()
        .unwrap()
        .into();
    (client, membership)
}

async fn quick_client(
    owner: &Client,
    user: &Client,
    _pool: &sqlx::SqlitePool,
    default: &Value,
    allowed: &[&Value],
) -> Client {
    let me = user.call("GET", "me", json!({}), None, None).await.1;
    let settings = owner.call("GET", "settings/quick-expense", json!({}), None, None).await;
    assert_eq!(settings.0, StatusCode::OK, "{}", settings.1);
    let updated = owner.call("PATCH", "settings/quick-expense", json!({
        "enabled": true,
        "user_id": me["user"]["id"],
        "default_account_id": default["id"],
        "account_ids": allowed.iter().map(|account| account["id"].clone()).collect::<Vec<_>>()
    }), None, Some(settings.1["revision"].as_i64().unwrap())).await;
    assert_eq!(updated.0, StatusCode::OK, "{}", updated.1);
    Client { app: owner.app.clone(), cookie: String::new(), csrf: String::new() }
}

#[tokio::test]
async fn unauthenticated_widget_accounts_show_accessible_balances_and_latest_activity() {
    let (owner, _) = setup().await;
    let (member, _) = partner(&owner).await;
    let anonymous = Client { app: owner.app.clone(), cookie: String::new(), csrf: String::new() };
    assert_eq!(anonymous.call("GET", "widgets/accounts", json!({}), None, None).await.0, StatusCode::NOT_FOUND);
    let now = chrono::Utc::now().with_timezone(&chrono_tz::Asia::Kolkata);
    let opening = (now - chrono::Duration::days(5)).to_rfc3339();
    let bank = owner.create("accounts", json!({"name":"Bank","subtype":"bank","currency":"INR","visibility":"shared","opening_balance":{"amount":"100.00","as_of":opening}})).await;
    let card = owner.create("accounts", json!({"name":"Card","subtype":"credit_card","currency":"INR","visibility":"shared","opening_balance":{"amount":"20.00","as_of":opening}})).await;
    let private = owner.create("accounts", json!({"name":"Private","subtype":"cash","currency":"INR","visibility":"private","opening_balance":{"amount":"999.00","as_of":opening}})).await;
    let unknown = owner.create("accounts", json!({"name":"Unknown","subtype":"cash","currency":"INR","visibility":"shared"})).await;
    let food = owner.category("Widget food", "expense").await;
    for (account, amount, offset) in [(&bank, "10.00", 2), (&bank, "5.00", 1), (&card, "3.00", 1)] {
        let at = now - chrono::Duration::days(offset);
        let mut tx = transaction("expense", amount, account, &food, "family");
        tx["effective_at"] = json!(at.to_rfc3339());
        tx["effective_date"] = json!(at.date_naive().to_string());
        owner.create("transactions", tx).await;
    }
    let member_id = member.call("GET", "me", json!({}), None, None).await.1["user"]["id"].clone();
    assert_eq!(owner.call("PATCH", "settings/widgets", json!({"enabled":true,"user_id":member_id.clone()}), None, Some(0)).await.0, StatusCode::OK);
    assert_eq!(anonymous.call("GET", "widgets/accounts", json!({}), None, None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(owner.call("PATCH", "settings/widgets", json!({"enabled":true,"user_id":member_id,"accounts_enabled":true}), None, Some(1)).await.0, StatusCode::OK);
    let result = anonymous.call("GET", "widgets/accounts", json!({}), None, None).await;
    assert_eq!(result.0, StatusCode::OK, "{}", result.1);
    assert_eq!(result.1["currency"], "INR");
    assert_eq!(result.1["success"], true);
    assert!(result.1["generated_at"].as_str().unwrap().ends_with("+05:30"));
    let accounts = result.1["accounts"].as_array().unwrap();
    assert_eq!(accounts.len(), 3);
    assert!(accounts.iter().all(|account| account["id"] != private["id"]));
    let find = |id: &Value| accounts.iter().find(|account| account["id"] == *id).unwrap();
    assert_eq!(find(&bank["id"])["balance"], "85.00");
    assert_eq!(find(&bank["id"])["last_transaction_date"], (now - chrono::Duration::days(1)).date_naive().to_string());
    assert_eq!(find(&card["id"])["type"], "credit_card");
    assert_eq!(find(&card["id"])["balance"], "-23.00");
    assert_eq!(find(&unknown["id"])["balance"], Value::Null);
    assert_eq!(find(&unknown["id"])["last_transaction_date"], Value::Null);
    assert_eq!(anonymous.call("GET", "widgets/accounts?scope=family", json!({}), None, None).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(owner.call("PATCH", "settings/widgets", json!({"enabled":false}), None, Some(2)).await.0, StatusCode::OK);
    assert_eq!(anonymous.call("GET", "widgets/accounts", json!({}), None, None).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn unauthenticated_widget_spending_uses_ledger_rules_and_account_filter() {
    let (owner, _) = setup().await;
    let (member, _) = partner(&owner).await;
    let anonymous = Client { app: owner.app.clone(), cookie: String::new(), csrf: String::new() };
    assert_eq!(anonymous.call("GET","widgets/spending",json!({}),None,None).await.0,StatusCode::NOT_FOUND);
    assert_eq!(anonymous.call("GET","analytics/summary?from=2026-10-01&to=2026-11-01",json!({}),None,None).await.0,StatusCode::UNAUTHORIZED);
    assert_eq!(member.call("GET","settings/widgets",json!({}),None,None).await.0,StatusCode::FORBIDDEN);
    let cash=owner.create("accounts",json!({"name":"Widget cash","subtype":"cash","currency":"INR","visibility":"shared"})).await;
    let bank=owner.create("accounts",json!({"name":"Widget bank","subtype":"bank","currency":"INR","visibility":"shared"})).await;
    let food=owner.category("Food","expense").await;
    let lunch=owner.create("categories",json!({"name":"Lunch","kind":"expense","parent_id":food["id"]})).await;
    let bills=owner.category("Bills","expense").await;
    let settlement=owner.category("Credit card settlement","expense").await;
    let me=owner.call("GET","me",json!({}),None,None).await.1;
    let enabled=owner.call("PATCH","settings/widgets",json!({"enabled":true,"user_id":me["user"]["id"]}),None,Some(0)).await;
    assert_eq!(enabled.0,StatusCode::OK,"{}",enabled.1);
    assert_eq!(enabled.1["family_enabled"],false);
    assert_eq!(anonymous.call("GET","widgets/spending?scope=family",json!({}),None,None).await.0,StatusCode::FORBIDDEN);
    assert_eq!(anonymous.call("GET","widgets/spending?scope=combined",json!({}),None,None).await.0,StatusCode::FORBIDDEN);
    assert_eq!(owner.call("PATCH","settings/widgets",json!({"enabled":false}),None,Some(0)).await.0,StatusCode::CONFLICT);
    assert_eq!(member.call("PATCH","settings/widgets",json!({"enabled":false}),None,Some(1)).await.0,StatusCode::FORBIDDEN);
    let now=chrono::Utc::now();
    let local=now.with_timezone(&chrono_tz::Asia::Kolkata);
    let make=|kind:&str,amount:&str,account:&Value,category:&Value| {
        let mut value=transaction(kind,amount,account,category,"family");
        value["effective_date"]=json!(local.date_naive().to_string());
        value["effective_at"]=json!(local.to_rfc3339());
        value
    };
    owner.create("transactions",make("expense","20.00",&cash,&lunch)).await;
    owner.create("transactions",make("refund","5.00",&cash,&lunch)).await;
    owner.create("transactions",make("expense","7.00",&bank,&bills)).await;
    owner.create("transactions",make("expense","11.00",&cash,&settlement)).await;
    let voided=owner.create("transactions",make("expense","13.00",&cash,&food)).await;
    assert_eq!(owner.call("DELETE",&format!("transactions/{}",voided["id"].as_str().unwrap()),json!({"reason":"Excluded test entry"}),None,Some(voided["revision"].as_i64().unwrap())).await.0,StatusCode::NO_CONTENT);
    owner.create("transactions",json!({"event_type":"transfer","amount":"3.00","currency":"INR","effective_date":local.date_naive().to_string(),"effective_at":local.to_rfc3339(),"description":"Card payment","allocations":[],"movements":[{"account_id":cash["id"],"amount":"-3.00"},{"account_id":bank["id"],"amount":"3.00"}]})).await;
    let later=(chrono::Utc::now()+chrono::Duration::days(1)).with_timezone(&chrono_tz::Asia::Kolkata);
    let mut future=make("expense","9.00",&cash,&food);
    future["effective_date"]=json!(later.date_naive().to_string());
    future["effective_at"]=json!(later.to_rfc3339());
    owner.create("transactions",future).await;
    owner.create("transactions",make("income","99.00",&cash,&owner.category("Salary","income").await)).await;
    assert_eq!(anonymous.call("GET","widgets/spending",json!({}),None,None).await.1["summary"]["month"]["spent"],"0.00");
    let family_setting=owner.call("PATCH","settings/widgets",json!({"enabled":true,"user_id":me["user"]["id"],"family_enabled":true}),None,Some(1)).await;
    assert_eq!(family_setting.0,StatusCode::OK,"{}",family_setting.1);
    let all=anonymous.call("GET","widgets/spending?scope=family",json!({}),None,None).await;
    assert_eq!(all.0,StatusCode::OK,"{}",all.1);
    assert_eq!(all.2["cache-control"],"private, max-age=300");
    assert_eq!(all.1["currency"],"INR");
    assert_eq!(all.1["timezone"],"Asia/Kolkata");
    assert_eq!(all.1["scope"],"family");
    for period in ["today","week","month"] {
        assert_eq!(all.1["summary"][period]["spent"],"22.00");
        assert_eq!(all.1["summary"][period]["transaction_count"],2);
    }
    let daily = all.1["daily_spending"].as_array().unwrap();
    assert_eq!(daily.len(), 7);
    assert_eq!(daily[0]["date"], (local.date_naive() - chrono::Duration::days(6)).to_string());
    assert_eq!(daily[6]["date"], local.date_naive().to_string());
    assert_eq!(daily[6]["spent"], "22.00");
    assert!(daily[..6].iter().all(|day| day["spent"] == "0.00"));
    assert_eq!(all.1["categories"]["total_spent"],"22.00");
    assert_eq!(all.1["categories"]["items"][0]["id"],food["id"]);
    assert_eq!(all.1["categories"]["items"][0]["amount"],"15.00");
    assert_eq!(all.1["categories"]["items"][0]["percentage"],68.18);
    assert_eq!(all.1["categories"]["items"][1]["amount"],"7.00");
    assert_eq!(anonymous.call("GET","widgets/spending?scope=family&category_limit=1",json!({}),None,None).await.1["categories"]["other_amount"],"7.00");
    let filtered=anonymous.call("GET",&format!("widgets/spending?scope=family&account_id={}&include_children=false&category_limit=1",cash["id"].as_str().unwrap()),json!({}),None,None).await;
    assert_eq!(filtered.0,StatusCode::OK,"{}",filtered.1);
    assert_eq!(filtered.1["summary"]["month"]["spent"],"15.00");
    assert_eq!(filtered.1["daily_spending"][6]["spent"],"15.00");
    assert_eq!(filtered.1["categories"]["items"][0]["id"],lunch["id"]);
    assert_eq!(filtered.1["categories"]["other_amount"],"0.00");
    assert_eq!(anonymous.call("GET","widgets/spending?category_limit=0",json!({}),None,None).await.0,StatusCode::BAD_REQUEST);
    assert_eq!(anonymous.call("GET","widgets/spending?account_id=invalid",json!({}),None,None).await.0,StatusCode::NOT_FOUND);
    let private_account=owner.create("accounts",json!({"name":"Owner private","subtype":"cash","currency":"INR","visibility":"private"})).await;
    let private_category=owner.create("categories",json!({"name":"Private spending","kind":"expense","visibility":"private"})).await;
    let mut private_expense=make("expense","4.00",&private_account,&private_category);
    private_expense["allocations"][0]["scope"]=json!("personal");
    owner.create("transactions",private_expense).await;
    assert_eq!(anonymous.call("GET","widgets/spending",json!({}),None,None).await.1["summary"]["month"]["spent"],"4.00");
    assert_eq!(anonymous.call("GET","widgets/spending",json!({}),None,None).await.1["daily_spending"][6]["spent"],"4.00");
    assert_eq!(anonymous.call("GET","widgets/spending?scope=combined",json!({}),None,None).await.1["summary"]["month"]["spent"],"26.00");
    let disabled=owner.call("PATCH","settings/widgets",json!({"enabled":false}),None,Some(2)).await;
    assert_eq!(disabled.0,StatusCode::OK,"{}",disabled.1);
    assert_eq!(anonymous.call("GET","widgets/spending",json!({}),None,None).await.0,StatusCode::NOT_FOUND);
    let member_id=member.call("GET","me",json!({}),None,None).await.1["user"]["id"].clone();
    let reenabled=owner.call("PATCH","settings/widgets",json!({"enabled":true,"user_id":member_id.clone(),"family_enabled":true}),None,Some(3)).await;
    assert_eq!(reenabled.0,StatusCode::OK,"{}",reenabled.1);
    assert_eq!(anonymous.call("GET","widgets/spending",json!({}),None,None).await.1["summary"]["month"]["spent"],"0.00");
    assert_eq!(anonymous.call("GET","widgets/spending?scope=family",json!({}),None,None).await.1["summary"]["month"]["spent"],"22.00");
    assert_eq!(anonymous.call("GET","widgets/spending?scope=combined",json!({}),None,None).await.1["summary"]["month"]["spent"],"22.00");
    assert_eq!(anonymous.call("GET",&format!("widgets/spending?account_id={}",private_account["id"].as_str().unwrap()),json!({}),None,None).await.0,StatusCode::NOT_FOUND);
    let family_off=owner.call("PATCH","settings/widgets",json!({"enabled":true,"user_id":member_id,"family_enabled":false}),None,Some(4)).await;
    assert_eq!(family_off.0,StatusCode::OK,"{}",family_off.1);
    assert_eq!(anonymous.call("GET","widgets/spending?scope=family",json!({}),None,None).await.0,StatusCode::FORBIDDEN);
    assert_eq!(anonymous.call("GET","widgets/spending",json!({}),None,None).await.0,StatusCode::OK);
}

#[tokio::test]
async fn widget_daily_spending_covers_seven_calendar_days_with_refunds_and_zeroes() {
    let (owner, _) = setup().await;
    let cash = owner.account("Daily cash", "cash").await;
    let bank = owner.account("Daily bank", "bank").await;
    let food = owner.category("Daily food", "expense").await;
    let me = owner.call("GET", "me", json!({}), None, None).await.1;
    let enabled = owner.call("PATCH", "settings/widgets", json!({
        "enabled": true, "user_id": me["user"]["id"]
    }), None, Some(0)).await;
    assert_eq!(enabled.0, StatusCode::OK, "{}", enabled.1);
    let local = chrono::Utc::now().with_timezone(&chrono_tz::Asia::Kolkata);
    for (offset, kind, amount, account) in [
        (6, "expense", "20.00", &cash),
        (6, "refund", "5.00", &cash),
        (6, "expense", "7.00", &bank),
        (7, "expense", "99.00", &cash),
    ] {
        let at = local - chrono::Duration::days(offset);
        let mut entry = transaction(kind, amount, account, &food, "personal");
        entry["effective_date"] = json!(at.date_naive().to_string());
        entry["effective_at"] = json!(at.to_rfc3339());
        owner.create("transactions", entry).await;
    }
    let anonymous = Client { app: owner.app.clone(), cookie: String::new(), csrf: String::new() };
    let response = anonymous.call("GET", "widgets/spending", json!({}), None, None).await;
    assert_eq!(response.0, StatusCode::OK, "{}", response.1);
    let days = response.1["daily_spending"].as_array().unwrap();
    assert_eq!(days.len(), 7);
    for (index, day) in days.iter().enumerate() {
        assert_eq!(day["date"], (local.date_naive() - chrono::Duration::days(6 - index as i64)).to_string());
        assert_eq!(day["spent"], if index == 0 { "22.00" } else { "0.00" });
    }
    let filtered = anonymous.call("GET", &format!("widgets/spending?account_id={}", cash["id"].as_str().unwrap()), json!({}), None, None).await;
    assert_eq!(filtered.0, StatusCode::OK, "{}", filtered.1);
    assert_eq!(filtered.1["daily_spending"][0]["spent"], "15.00");
    assert_eq!(filtered.1["daily_spending"][6]["spent"], filtered.1["summary"]["today"]["spent"]);
}

#[tokio::test]
async fn widget_expense_calendar_covers_full_month_and_deduplicates_family_spending() {
    let (owner, _) = setup().await;
    let anonymous = Client { app: owner.app.clone(), cookie: String::new(), csrf: String::new() };
    assert_eq!(anonymous.call("GET", "widgets/expense-calendar?scope=family&month=2026-10", json!({}), None, None).await.0, StatusCode::NOT_FOUND);
    let account = owner.account("Calendar cash", "cash").await;
    let other = owner.account("Calendar bank", "bank").await;
    let food = owner.category("Calendar food", "expense").await;
    let bills = owner.category("Calendar bills", "expense").await;
    let settlement = owner.category("Credit card repayment", "expense").await;
    let me = owner.call("GET", "me", json!({}), None, None).await.1;
    owner.call("PATCH", "settings/widgets", json!({"enabled":true,"user_id":me["user"]["id"]}), None, Some(0)).await;
    assert_eq!(anonymous.call("GET", "widgets/expense-calendar?scope=family&month=2026-10", json!({}), None, None).await.0, StatusCode::FORBIDDEN);
    owner.call("PATCH", "settings/widgets", json!({"enabled":true,"user_id":me["user"]["id"],"family_enabled":true}), None, Some(1)).await;
    let today = chrono::Utc::now().with_timezone(&chrono_tz::Asia::Kolkata).date_naive();
    let first = today.with_day(1).unwrap();
    let month = first.format("%Y-%m").to_string();
    let make = |kind: &str, amount: &str, category: &Value| {
        let mut entry = transaction(kind, amount, &account, category, "family");
        entry["effective_date"] = json!(first.to_string());
        entry["effective_at"] = json!(format!("{first}T00:00:00+05:30"));
        entry
    };
    let mut split = make("expense", "20.00", &food);
    split["allocations"] = json!([
        {"category_id":food["id"],"scope":"family","amount":"12.00"},
        {"category_id":bills["id"],"scope":"family","amount":"8.00"}
    ]);
    owner.create("transactions", split).await;
    owner.create("transactions", make("refund", "5.00", &food)).await;
    owner.create("transactions", make("expense", "9.00", &settlement)).await;
    let mut second_account_expense = make("expense", "7.00", &food);
    second_account_expense["movements"][0]["account_id"] = other["id"].clone();
    owner.create("transactions", second_account_expense).await;
    owner.create("transactions", json!({"event_type":"transfer","amount":"3.00","currency":"INR","effective_date":first.to_string(),"allocations":[],"movements":[{"account_id":account["id"],"amount":"-3.00"},{"account_id":other["id"],"amount":"3.00"}]})).await;
    let mut personal = make("expense", "4.00", &food);
    personal["allocations"][0]["scope"] = json!("personal");
    owner.create("transactions", personal).await;
    let path = format!("widgets/expense-calendar?scope=family&month={month}");
    let result = anonymous.call("GET", &path, json!({}), None, None).await;
    assert_eq!(result.0, StatusCode::OK, "{}", result.1);
    assert_eq!(result.2["cache-control"], "private, max-age=300");
    assert_eq!(result.1["month"], month);
    assert_eq!(result.1["currency"], "INR");
    assert_eq!(result.1["complete"], true);
    let days = result.1["days"].as_array().unwrap();
    let next_month_start = first.checked_add_months(chrono::Months::new(1)).unwrap();
    assert_eq!(days.len(), (next_month_start-first).num_days() as usize);
    assert_eq!(result.1["today"], today.to_string());
    assert_eq!(result.1["timezone"], "Asia/Kolkata");
    for (index, day) in days.iter().enumerate() {
        let date = first + chrono::Duration::days(index as i64);
        assert_eq!(day["date"], date.to_string());
        assert_eq!(day["is_future"], date > today);
    }
    assert_eq!(days[0]["date"], first.to_string());
    assert_eq!(days[0]["expense"], 22.0);
    assert!(days[1..].iter().all(|day| day["expense"].as_f64() == Some(0.0)));
    assert_eq!(anonymous.call("GET", &format!("widgets/expense-calendar?scope=combined&month={month}"), json!({}), None, None).await.1["days"][0]["expense"], 26.0);
    let filtered = anonymous.call("GET", &format!("{path}&account_id={}", account["id"].as_str().unwrap()), json!({}), None, None).await;
    assert_eq!(filtered.0, StatusCode::OK, "{}", filtered.1);
    assert_eq!(filtered.1["days"][0]["expense"], 15.0);
    assert_eq!(anonymous.call("GET", &format!("{path}&account_id=unknown"), json!({}), None, None).await.0, StatusCode::NOT_FOUND);
    let widget_settings = owner.call("GET", "settings/widgets", json!({}), None, None).await.1;
    assert!(widget_settings["accounts"].as_array().unwrap().iter().any(|entry| entry["id"] == account["id"]));
    let (partner, _) = partner(&owner).await;
    let partner_private = partner.account("Partner private", "bank").await;
    let shared = owner.create("accounts", json!({"name":"Shared calendar bank","subtype":"bank","currency":"INR","visibility":"shared"})).await;
    let partner_id = partner.call("GET", "me", json!({}), None, None).await.1["user"]["id"].as_str().unwrap().to_owned();
    let selected = owner.call("GET", &format!("settings/widgets?user_id={partner_id}"), json!({}), None, None).await;
    assert_eq!(selected.0, StatusCode::OK, "{}", selected.1);
    let selected_accounts = selected.1["accounts"].as_array().unwrap();
    assert!(selected_accounts.iter().any(|entry| entry["id"] == shared["id"]));
    assert!(!selected_accounts.iter().any(|entry| entry["id"] == partner_private["id"] || entry["id"] == account["id"]));
    let previous = first - chrono::Duration::days(1);
    let previous_month = previous.format("%Y-%m").to_string();
    let past = anonymous.call("GET", &format!("widgets/expense-calendar?scope=family&month={previous_month}"), json!({}), None, None).await.1;
    assert_eq!(past["complete"], true);
    assert_eq!(past["days"].as_array().unwrap().len(), previous.day() as usize);
    let next = first.checked_add_months(chrono::Months::new(1)).unwrap();
    let next_month = next.format("%Y-%m").to_string();
    let mut future_entry = make("expense", "99.00", &food);
    future_entry["effective_date"] = json!(next.to_string());
    future_entry["effective_at"] = json!(format!("{next}T00:00:00+05:30"));
    owner.create("transactions", future_entry).await;
    let future = anonymous.call("GET", &format!("widgets/expense-calendar?scope=family&month={next_month}"), json!({}), None, None).await.1;
    assert_eq!(future["complete"], false);
    let future_days = future["days"].as_array().unwrap();
    assert_eq!(future_days.len(), (next.checked_add_months(chrono::Months::new(1)).unwrap()-next).num_days() as usize);
    assert!(future_days.iter().all(|day| day["expense"].as_f64() == Some(0.0) && day["is_future"] == true));
    let october = anonymous.call("GET", "widgets/expense-calendar?scope=family&month=2026-10", json!({}), None, None).await;
    assert_eq!(october.0, StatusCode::OK, "{}", october.1);
    assert_eq!(october.1["days"].as_array().unwrap().len(), 31);
    assert_eq!(october.1["days"][22]["date"], "2026-10-23");
    for leap_month in ["2024-02", "2025-02"] {
        let result = anonymous.call("GET", &format!("widgets/expense-calendar?month={leap_month}"), json!({}), None, None).await;
        assert_eq!(result.0, StatusCode::OK, "{}", result.1);
        assert_eq!(result.1["days"].as_array().unwrap().len(), if leap_month == "2024-02" {29} else {28});
    }
    assert_eq!(anonymous.call("GET", "widgets/expense-calendar?month=2026-13", json!({}), None, None).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(anonymous.call("GET", "widgets/expense-calendar?extra=1", json!({}), None, None).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn owner_configures_quick_expenses_in_settings_and_can_disable_them() {
    let (owner, _) = setup().await;
    let (member, _) = partner(&owner).await;
    let cash = owner.account("NAS cash", "cash").await;
    let other = owner.account("NAS bank", "bank").await;
    let anonymous = Client { app: owner.app.clone(), cookie: String::new(), csrf: String::new() };
    let initial = owner.call("GET", "settings/quick-expense", json!({}), None, None).await;
    assert_eq!(initial.0, StatusCode::OK);
    assert_eq!(initial.1["enabled"], false);
    assert_eq!(initial.1["revision"], 0);
    assert!(initial.1["accounts"].as_array().unwrap().iter().any(|a| a["id"] == cash["id"]));
    assert_eq!(member.call("GET", "settings/quick-expense", json!({}), None, None).await.0, StatusCode::FORBIDDEN);
    let me = owner.call("GET", "me", json!({}), None, None).await.1;
    let bad = owner.call("PATCH", "settings/quick-expense", json!({
        "enabled":true,"user_id":me["user"]["id"],"default_account_id":cash["id"],"account_ids":[other["id"]]
    }), None, Some(0)).await;
    assert_eq!(bad.0, StatusCode::BAD_REQUEST, "{}", bad.1);
    let enabled = owner.call("PATCH", "settings/quick-expense", json!({
        "enabled":true,"user_id":me["user"]["id"],"default_account_id":cash["id"],"account_ids":[cash["id"]]
    }), None, Some(0)).await;
    assert_eq!(enabled.0, StatusCode::OK, "{}", enabled.1);
    assert_eq!(enabled.1["revision"], 1);
    assert_eq!(anonymous.call("GET", "quick-transactions/options", json!({}), None, None).await.1["default_account_id"], cash["id"]);
    assert_eq!(member.call("PATCH", "settings/quick-expense", json!({"enabled":false}), None, Some(1)).await.0, StatusCode::FORBIDDEN);
    let disabled = owner.call("PATCH", "settings/quick-expense", json!({"enabled":false}), None, Some(1)).await;
    assert_eq!(disabled.0, StatusCode::OK, "{}", disabled.1);
    assert_eq!(disabled.1["revision"], 2);
    assert_eq!(anonymous.call("GET", "quick-transactions/options", json!({}), None, None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(anonymous.call("POST", "quick-transactions", json!({"amount":"1.00","category_id":"any"}), Some("disabled"), None).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn quick_expense_creates_normal_ledger_entry_with_defaults_and_options() {
    let (owner, pool) = setup().await;
    let account = owner.account("Quick cash", "cash").await;
    let second_account = owner.account("Second bank", "bank").await;
    let category = owner.category("Groceries", "expense").await;
    let income = owner.category("Salary", "income").await;
    let quick = quick_client(&owner, &owner, &pool, &account, &[&account, &second_account]).await;
    let options = quick
        .call("GET", "quick-transactions/options", json!({}), None, None)
        .await;
    assert_eq!(options.0, StatusCode::OK, "{}", options.1);
    assert_eq!(options.1["default_account_id"], account["id"]);
    assert_eq!(options.1["accounts"][0]["currency"], "INR");
    assert!(
        options.1["categories"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == category["id"])
    );
    assert!(
        !options.1["categories"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == income["id"])
    );
    let request =
        json!({"amount":"12.34","category_id":category["id"],"occurred_at":"2026-10-10T22:45:00Z"});
    let saved = quick
        .call(
            "POST",
            "quick-transactions",
            request,
            Some("quick-one"),
            None,
        )
        .await;
    assert_eq!(saved.0, StatusCode::CREATED, "{}", saved.1);
    assert_eq!(saved.1["message"], "Expense recorded.");
    assert_eq!(saved.1["effective_date"], "2026-10-11");
    assert_eq!(saved.1["account_id"], account["id"]);
    let entry = owner
        .call(
            "GET",
            &format!("transactions/{}", saved.1["id"].as_str().unwrap()),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(entry["amount"], "12.34");
    assert_eq!(entry["description"], "Quick expense");
    assert_eq!(entry["movements"][0]["amount"], "-12.34");
    assert_eq!(entry["allocations"][0]["category_id"], category["id"]);
    assert_eq!(entry["allocations"][0]["scope"], "personal");
    let ledger = owner
        .call(
            "GET",
            &format!(
                "accounts/{}/ledger?from=2026-10-01&to=2026-11-01",
                account["id"].as_str().unwrap()
            ),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert!(
        ledger["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["transaction_id"] == saved.1["id"] && row["movement"] == "-12.34")
    );
    let report = owner
        .call(
            "GET",
            "analytics/summary?from=2026-10-01&to=2026-11-01&scope=personal&currency=INR",
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(report["net_spending"], "12.34");
    let before = chrono::Utc::now();
    let another = quick.call("POST", "quick-transactions", json!({"amount":"1.00","category_id":category["id"],"account_id":second_account["id"],"description":"Tea"}), Some("quick-second"), None).await;
    let after = chrono::Utc::now();
    assert_eq!(another.0, StatusCode::CREATED, "{}", another.1);
    assert_eq!(another.1["account_id"], second_account["id"]);
    let recorded = owner.call("GET", &format!("transactions/{}", another.1["id"].as_str().unwrap()), json!({}), None, None).await.1;
    let instant = chrono::DateTime::parse_from_rfc3339(recorded["effective_at"].as_str().unwrap()).unwrap().with_timezone(&chrono::Utc);
    assert!(instant >= before && instant <= after);
    assert_eq!(recorded["effective_date"], instant.with_timezone(&chrono_tz::Asia::Kolkata).date_naive().to_string());
}

#[tokio::test]
async fn quick_expense_rejects_invalid_inputs_and_keeps_other_routes_authenticated() {
    let (owner, pool) = setup().await;
    let account = owner.account("Bank", "bank").await;
    let other = owner.account("Other", "bank").await;
    let expense = owner.category("Food", "expense").await;
    let income = owner.category("Pay", "income").await;
    let base = json!({"amount":"10.00","category_id":expense["id"]});
    let disabled = Client {
        app: owner.app.clone(),
        cookie: String::new(),
        csrf: String::new(),
    };
    for (method, path) in [
        ("GET", "quick-transactions/options"),
        ("POST", "quick-transactions"),
    ] {
        assert_eq!(
            disabled
                .call(method, path, base.clone(), Some("disabled"), None)
                .await
                .0,
            StatusCode::NOT_FOUND
        );
    }
    let quick = quick_client(&owner, &owner, &pool, &account, &[&account]).await;
    assert_eq!(
        quick
            .call("GET", "transactions", json!({}), None, None)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    for (body, status) in [
        (
            json!({"amount":10,"category_id":expense["id"]}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"amount":"0.00","category_id":expense["id"]}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"amount":"-1.00","category_id":expense["id"]}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"amount":"1.001","category_id":expense["id"]}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"amount":"1.00","category_id":income["id"]}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"amount":"1.00","category_id":expense["id"],"account_id":other["id"]}),
            StatusCode::FORBIDDEN,
        ),
        (
            json!({"amount":"1.00","category_id":expense["id"],"occurred_at":"yesterday"}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"amount":"1.00","category_id":expense["id"],"user_id":"spoof"}),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let result = quick
            .call(
                "POST",
                "quick-transactions",
                body,
                Some(&uuid::Uuid::new_v4().to_string()),
                None,
            )
            .await;
        assert_eq!(result.0, status, "{}", result.1);
        assert!(result.1["error"]["code"].is_string());
    }
    assert_eq!(
        quick
            .call("POST", "quick-transactions", base, None, None)
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn quick_expense_permissions_idempotency_and_concurrent_retries() {
    let (owner, pool) = setup().await;
    set_family_controls(&owner,true).await;
    let (member, _) = partner(&owner).await;
    let shared = owner
        .create(
            "accounts",
            json!({"name":"Shared","subtype":"bank","currency":"INR","visibility":"shared"}),
        )
        .await;
    let private = owner
        .create(
            "accounts",
            json!({"name":"Private","subtype":"bank","currency":"INR","visibility":"private"}),
        )
        .await;
    let food = owner
        .create(
            "categories",
            json!({"name":"Food","kind":"expense","visibility":"shared"}),
        )
        .await;
    let secret = owner
        .create(
            "categories",
            json!({"name":"Secret","kind":"expense","visibility":"private"}),
        )
        .await;
    let quick = quick_client(&owner, &member, &pool, &shared, &[&shared]).await;
    let options = quick
        .call("GET", "quick-transactions/options", json!({}), None, None)
        .await
        .1;
    assert_eq!(options["accounts"].as_array().unwrap().len(), 1);
    assert!(
        !options["categories"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == secret["id"])
    );
    assert_eq!(
        quick
            .call(
                "POST",
                "quick-transactions",
                json!({"amount":"1.00","category_id":food["id"],"account_id":private["id"]}),
                Some("private-account"),
                None
            )
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        quick
            .call(
                "POST",
                "quick-transactions",
                json!({"amount":"1.00","category_id":secret["id"]}),
                Some("private-category"),
                None
            )
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    let request = json!({"amount":"9.50","category_id":food["id"],"description":"Lunch","occurred_at":"2026-10-10T12:00:00+05:30"});
    let (first, second) = tokio::join!(
        quick.call(
            "POST",
            "quick-transactions",
            request.clone(),
            Some("same-submission"),
            None
        ),
        quick.call(
            "POST",
            "quick-transactions",
            request.clone(),
            Some("same-submission"),
            None
        )
    );
    assert_eq!(first.0, StatusCode::CREATED, "{}", first.1);
    assert_eq!(second.0, StatusCode::CREATED, "{}", second.1);
    assert_eq!(first.1, second.1);
    assert_eq!(
        quick
            .call(
                "POST",
                "quick-transactions",
                request.clone(),
                Some("same-submission"),
                None
            )
            .await
            .1,
        first.1
    );
    let changed = json!({"amount":"10.00","category_id":food["id"],"description":"Lunch","occurred_at":"2026-10-10T12:00:00+05:30"});
    let conflict = quick
        .call(
            "POST",
            "quick-transactions",
            changed,
            Some("same-submission"),
            None,
        )
        .await;
    assert_eq!(conflict.0, StatusCode::CONFLICT);
    assert_eq!(conflict.1["error"]["code"], "idempotency_key_reused");
    let entries = owner
        .call("GET", "transactions", json!({}), None, None)
        .await
        .1;
    assert_eq!(
        entries["data"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["description"] == "Lunch")
            .count(),
        1
    );
    let saved = owner
        .call(
            "GET",
            &format!("transactions/{}", first.1["id"].as_str().unwrap()),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(
        saved["entered_by"],
        member.call("GET", "me", json!({}), None, None).await.1["user"]["id"]
    );
    assert_eq!(saved["allocations"][0]["scope"], "family");
}

#[tokio::test]
async fn invited_member_can_record_family_spending() {
    let (owner, _) = setup().await;
    set_family_controls(&owner,true).await;
    let (member, membership) = partner(&owner).await;
    assert_eq!(membership["role"], "member");
    let account = owner
        .create(
            "accounts",
            json!({"name":"Shared cash","subtype":"cash","currency":"INR","visibility":"shared"}),
        )
        .await;
    let category = owner.category("Groceries", "expense").await;
    let entry = member
        .transaction("expense", "125.00", &account, &category, "family")
        .await;
    let member_id = member.call("GET", "me", json!({}), None, None).await.1["user"]["id"].clone();
    assert_eq!(entry["entered_by"], member_id);
    let owner_entry = owner
        .call(
            "GET",
            &format!("transactions/{}", entry["id"].as_str().unwrap()),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(owner_entry.0, StatusCode::OK, "{}", owner_entry.1);
    assert_eq!(owner_entry.1["entered_by"], member_id);
    for client in [&owner, &member] {
        let summary = client
            .call(
                "GET",
                "analytics/summary?scope=family&from=2026-09-01&to=2026-10-01",
                json!({}),
                None,
                None,
            )
            .await;
        assert_eq!(summary.0, StatusCode::OK, "{}", summary.1);
        assert_eq!(summary.1["net_spending"], "125.00");
    }
}

#[tokio::test]
async fn combined_reports_and_transactions_include_own_personal_and_shared_once() {
    let (owner, _) = setup().await;
    set_family_controls(&owner,true).await;
    let (member, _) = partner(&owner).await;
    let account = owner
        .create(
            "accounts",
            json!({"name":"Shared cash","subtype":"cash","currency":"INR","visibility":"shared"}),
        )
        .await;
    let category = owner.category("Groceries", "expense").await;
    let mixed = owner.create("transactions", json!({"event_type":"expense","amount":"100.00","currency":"INR","effective_date":"2026-09-15","description":"Mixed expense","movements":[{"account_id":account["id"],"amount":"-100.00"}],"allocations":[{"category_id":category["id"],"amount":"60.00","scope":"personal"},{"category_id":category["id"],"amount":"40.00","scope":"family"}]})).await;
    let shared = member
        .transaction("expense", "25.00", &account, &category, "family")
        .await;
    let private = member
        .transaction("expense", "10.00", &account, &category, "personal")
        .await;
    let period = "from=2026-09-01&to=2026-10-01";
    for (scope, expected) in [
        ("personal", "60.00"),
        ("family", "65.00"),
        ("combined", "125.00"),
    ] {
        let summary = owner
            .call(
                "GET",
                &format!("analytics/summary?scope={scope}&{period}"),
                json!({}),
                None,
                None,
            )
            .await;
        assert_eq!(summary.0, StatusCode::OK, "{}", summary.1);
        assert_eq!(summary.1["net_spending"], expected);
        let categories = owner
            .call(
                "GET",
                &format!("analytics/categories?scope={scope}&{period}"),
                json!({}),
                None,
                None,
            )
            .await
            .1;
        assert_eq!(categories["data"][0]["amount"], expected);
        let types = owner
            .call(
                "GET",
                &format!("analytics/types?scope={scope}&{period}"),
                json!({}),
                None,
                None,
            )
            .await
            .1;
        assert_eq!(types["data"][0]["amount"], expected);
        let transactions = owner
            .call(
                "GET",
                &format!("transactions?scope={scope}&{period}"),
                json!({}),
                None,
                None,
            )
            .await;
        assert_eq!(transactions.0, StatusCode::OK, "{}", transactions.1);
        let rows = transactions.1["data"].as_array().unwrap();
        assert_eq!(rows.iter().filter(|v| v["id"] == mixed["id"]).count(), 1);
        assert!(!rows.iter().any(|v| v["id"] == private["id"]));
        assert_eq!(
            rows.iter().any(|v| v["id"] == shared["id"]),
            scope != "personal"
        );
        let mixed_row = rows.iter().find(|v| v["id"] == mixed["id"]).unwrap();
        assert_eq!(
            mixed_row["allocations"].as_array().unwrap().len(),
            if scope == "combined" { 2 } else { 1 }
        );
    }
    let member_combined = member
        .call(
            "GET",
            &format!("analytics/summary?scope=combined&{period}"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(member_combined["net_spending"], "75.00");
}

#[tokio::test]
async fn existing_member_accepting_another_household_invite_switches_session() {
    let (owner, pool) = setup().await;
    let (partner, _) = partner(&owner).await;
    let original = owner.call("GET", "me", json!({}), None, None).await.1;
    let second = uuid::Uuid::new_v4().to_string();
    let mut document = original["household"].clone();
    document["id"] = json!(second);
    document["name"] = json!("Second household");
    sqlx::query("INSERT INTO households(id,document) VALUES(?,?)")
        .bind(&second)
        .bind(document.to_string())
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO memberships(id,household_id,user_id,role) VALUES(?,?,?,'owner')")
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(&second)
        .bind(original["user"]["id"].as_str().unwrap())
        .execute(&pool)
        .await
        .unwrap();
    let login = owner
        .call(
            "POST",
            "auth/login",
            json!({"email":"owner@example.test","password":"synthetic-password-123"}),
            None,
            None,
        )
        .await;
    assert_eq!(login.0, StatusCode::OK);
    let mut second_owner = owner.clone();
    second_owner.cookie = login.2["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .into();
    second_owner.csrf = login.1["csrf_token"].as_str().unwrap().into();
    assert_eq!(
        second_owner
            .call("GET", "me", json!({}), None, None)
            .await
            .1["household"]["id"],
        second
    );
    let token = finwise_api::auth::token();
    second_owner
        .create(
            &format!("households/{second}/invites"),
            json!({"email":"partner@example.test","role":"member","token":token}),
        )
        .await;
    let accepted = partner
        .call(
            "POST",
            &format!("invites/{token}/accept"),
            json!({}),
            Some("existing-member-join"),
            None,
        )
        .await;
    assert_eq!(accepted.0, StatusCode::OK, "{}", accepted.1);
    assert_eq!(
        partner.call("GET", "me", json!({}), None, None).await.1["household"]["id"],
        second
    );
}

#[tokio::test]
async fn private_accounts_are_hidden_from_owner_and_revocation_is_immediate() {
    let (owner, _) = setup().await;
    let (partner, membership) = partner(&owner).await;
    let private = partner.account("Private bank", "bank").await;
    let category = owner.category("Food", "expense").await;
    let transaction = partner
        .transaction("expense", "700.00", &private, &category, "personal")
        .await;
    for path in [
        format!("accounts/{}", private["id"].as_str().unwrap()),
        format!("accounts/{}/ledger", private["id"].as_str().unwrap()),
        format!(
            "accounts/{}/balance-at?as_of=2026-09-15T00%3A00%3A00%2B05%3A30",
            private["id"].as_str().unwrap()
        ),
        format!("transactions/{}", transaction["id"].as_str().unwrap()),
        format!(
            "transactions/{}/revisions",
            transaction["id"].as_str().unwrap()
        ),
    ] {
        assert_eq!(
            owner.call("GET", &path, json!({}), None, None).await.0,
            StatusCode::NOT_FOUND
        );
    }
    assert!(
        owner.call("GET", "accounts", json!({}), None, None).await.1["data"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        owner
            .call(
                "GET",
                "transactions?account_type=bank",
                json!({}),
                None,
                None
            )
            .await
            .1["data"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        owner
            .call(
                "GET",
                "analytics/summary?scope=family&from=2026-09-01&to=2026-10-01",
                json!({}),
                None,
                None
            )
            .await
            .1["net_spending"],
        "0.00"
    );
    let me = owner.call("GET", "me", json!({}), None, None).await.1;
    let grant_path = format!(
        "accounts/{}/access/{}",
        private["id"].as_str().unwrap(),
        me["membership"]["id"].as_str().unwrap()
    );
    assert_eq!(
        owner
            .call("PUT", &grant_path, json!({"granted":true}), None, Some(1))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        partner
            .call("PUT", &grant_path, json!({"granted":true}), None, Some(1))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        owner
            .call(
                "GET",
                &format!("transactions/{}", transaction["id"].as_str().unwrap()),
                json!({}),
                None,
                None
            )
            .await
            .0,
        StatusCode::OK
    );
    let revoke_path = format!(
        "households/{}/members/{}",
        me["household"]["id"].as_str().unwrap(),
        membership["id"].as_str().unwrap()
    );
    assert_eq!(
        owner
            .call("DELETE", &revoke_path, json!({}), None, Some(1))
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        partner.call("GET", "me", json!({}), None, None).await.0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn budgets_refunds_reporting_periods_and_revision_history() {
    let (client, _) = setup().await;
    let bank = client.account("Shared bank", "bank").await;
    let category = client.category("Groceries", "expense").await;
    client
        .transaction("expense", "3000.00", &bank, &category, "family")
        .await;
    client
        .transaction("expense", "2000.00", &bank, &category, "family")
        .await;
    client
        .transaction("refund", "500.00", &bank, &category, "family")
        .await;
    let plan=client.create("budgets",json!({"month":"2026-09","scope":"family","currency":"INR","expected_income":"20000.00","savings_goal":"3000.00","lines":[{"category_id":category["id"],"amount":"10000.00"}]})).await;
    let path = format!("budgets/{}", plan["id"].as_str().unwrap());
    let tracking = client
        .call("GET", &format!("{path}/tracking"), json!({}), None, None)
        .await;
    assert_eq!(tracking.0, StatusCode::OK, "{}", tracking.1);
    assert_eq!(tracking.1["data"][0]["actual"], "4500.00");
    assert_eq!(tracking.1["data"][0]["remaining"], "5500.00");
    assert_eq!(tracking.1["meta"]["complete"], false);
    let summary = client
        .call(
            "GET",
            "analytics/summary?scope=family&from=2026-09-01&to=2026-10-01",
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(summary["net_spending"], tracking.1["data"][0]["actual"]);
    assert_eq!(
        client
            .call(
                "GET",
                "analytics/summary?scope=family&from=2026-09-01&to=2026-09-15",
                json!({}),
                None,
                None
            )
            .await
            .1["net_spending"],
        "0.00"
    );
    let activated = client
        .call(
            "POST",
            &format!("{path}/activate"),
            json!({}),
            Some("activate"),
            Some(1),
        )
        .await;
    assert_eq!(activated.1["state"], "active");
    assert_eq!(
        client
            .call("GET", &format!("{path}/revisions"), json!({}), None, None)
            .await
            .1["data"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let preview = client
        .call(
            "POST",
            &format!("{path}/plan-preview"),
            json!({"expected_income":"22000.00","lines":[{"category_id":category["id"],"amount":"12000.00"}]}),
            Some("preview-budget-increase"),
            Some(2),
        )
        .await;
    assert_eq!(preview.0,StatusCode::OK,"{}",preview.1);
    assert_eq!(preview.1["before"]["total_allowance"],"10000.00");
    assert_eq!(preview.1["after"]["total_allowance"],"12000.00");
    let edited = client.call("POST",&format!("{path}/amendments"),json!({"proposal":preview.1["proposal"],"preview_hash":preview.1["preview_hash"],"reason":"Adjust grocery allowance after review"}),Some("amend-budget-increase"),Some(2)).await;
    assert_eq!(edited.0, StatusCode::OK, "{}", edited.1);
    assert_eq!(edited.1["revision"], 3);
    assert_eq!(
        client
            .call("GET", &format!("{path}/tracking"), json!({}), None, None)
            .await
            .1["data"][0]["remaining"],
        "7500.00"
    );
    let copied = client
        .call(
            "POST",
            &format!("{path}/copy"),
            json!({"month":"2026-10"}),
            Some("copy"),
            Some(3),
        )
        .await;
    assert_eq!(copied.0, StatusCode::CREATED);
    assert_eq!(copied.1["state"], "draft");
    assert_eq!(copied.1["savings_goal"], "3000.00");
    assert_ne!(copied.1["id"], plan["id"]);
}

#[tokio::test]
async fn budget_amendment_previews_balanced_move_and_requires_reason_and_funding_review() {
    let (client, _) = setup().await;
    let shopping = client.category("Shopping", "expense").await;
    let dining = client.category("Dining", "expense").await;
    let plan = client.create("budgets",json!({"month":"2026-09","scope":"personal","currency":"INR","expected_income":"5000.00","lines":[{"category_id":shopping["id"],"amount":"4000.00"},{"category_id":dining["id"],"amount":"1000.00"}]})).await;
    let root = format!("budgets/{}",plan["id"].as_str().unwrap());
    assert_eq!(client.call("PATCH",&root,json!({"expected_income":"6000.00"}),None,Some(1)).await.0,StatusCode::CONFLICT);
    assert_eq!(client.call("POST",&format!("{root}/plan-preview"),json!({"lines":[{"category_id":dining["id"],"amount":"1000"},{"category_id":shopping["id"],"amount":"4000.00"}]}),Some("unchanged-budget-preview"),Some(1)).await.0,StatusCode::BAD_REQUEST);
    let proposal = json!({"lines":[{"category_id":shopping["id"],"amount":"2000.00"},{"category_id":dining["id"],"amount":"3000.00"}]});
    let preview = client.call("POST",&format!("{root}/plan-preview"),proposal,Some("balanced-preview"),Some(1)).await;
    assert_eq!(preview.0,StatusCode::OK,"{}",preview.1);
    assert_eq!(preview.1["total_allowance_delta"],"0.00");
    assert_eq!(preview.1["after"]["funding_gap"],"0.00");
    assert_eq!(preview.1["category_changes"].as_array().unwrap().len(),2);
    let path = format!("{root}/amendments");
    let body = json!({"proposal":preview.1["proposal"],"preview_hash":preview.1["preview_hash"],"reason":"Move unused shopping allowance to dining"});
    assert_eq!(client.call("POST",&path,json!({"proposal":preview.1["proposal"],"preview_hash":"wrong","reason":"Move allowance"}),Some("wrong-amendment-preview"),Some(1)).await.0,StatusCode::CONFLICT);
    assert_eq!(client.call("POST",&path,json!({"proposal":preview.1["proposal"],"preview_hash":preview.1["preview_hash"],"reason":""}),Some("missing-amendment-reason"),Some(1)).await.0,StatusCode::BAD_REQUEST);
    let saved = client.call("POST",&path,body.clone(),Some("balanced-amendment"),Some(1)).await;
    assert_eq!(saved.0,StatusCode::OK,"{}",saved.1);
    assert_eq!(saved.1["revision"],2);
    assert_eq!(saved.1["last_amendment"]["reason"],"Move unused shopping allowance to dining");
    let history = client.call("GET",&format!("{root}/revisions"),json!({}),None,None).await.1;
    assert!(history["data"].as_array().unwrap().iter().any(|entry| entry["action"]=="budget_amendment" && entry["after"]["last_amendment"]["reason"]=="Move unused shopping allowance to dining"));
    assert_eq!(client.call("POST",&path,body,Some("stale-amendment"),Some(1)).await.0,StatusCode::CONFLICT);
    let larger = client.call("POST",&format!("{root}/plan-preview"),json!({"lines":[{"category_id":shopping["id"],"amount":"3000.00"},{"category_id":dining["id"],"amount":"3000.00"}]}),Some("unfunded-preview"),Some(2)).await;
    assert_eq!(larger.0,StatusCode::OK,"{}",larger.1);
    assert_eq!(larger.1["unfunded_warning"],true);
    let unfunded = json!({"proposal":larger.1["proposal"],"preview_hash":larger.1["preview_hash"],"reason":"Increase allowance using other funds"});
    assert_eq!(client.call("POST",&path,unfunded.clone(),Some("unfunded-unconfirmed"),Some(2)).await.0,StatusCode::CONFLICT);
    let mut confirmed = unfunded;
    confirmed["accept_unfunded"] = json!(true);
    assert_eq!(client.call("POST",&path,confirmed,Some("unfunded-confirmed"),Some(2)).await.0,StatusCode::OK);
}

#[tokio::test]
async fn family_budget_people_reconciles_explicit_shares_and_unassigned() {
    let (owner, _) = setup().await;
    let (partner_client, _) = partner(&owner).await;
    let owner_id = owner.call("GET", "me", json!({}), None, None).await.1["user"]["id"].as_str().unwrap().to_owned();
    let partner_id = partner_client.call("GET", "me", json!({}), None, None).await.1["user"]["id"].as_str().unwrap().to_owned();
    let account = owner.create("accounts", json!({"name":"Shared bank","subtype":"bank","currency":"INR","visibility":"shared"})).await;
    let groceries = owner.category("Groceries", "expense").await;
    let mut purchase = transaction("expense", "4000.00", &account, &groceries, "family");
    purchase["allocations"] = json!([
        {"category_id":groceries["id"],"amount":"2000.00","scope":"family","budget_destination":owner_id},
        {"category_id":groceries["id"],"amount":"2000.00","scope":"family","budget_destination":partner_id}
    ]);
    owner.create("transactions", purchase).await;
    owner.transaction("expense", "300.00", &account, &groceries, "family").await;
    let plan = owner.create("budgets", json!({"month":"2026-09","scope":"family","currency":"INR","expected_income":"5000.00","lines":[{"category_id":groceries["id"],"amount":"5000.00"}],"people_limits":[{"destination":owner_id,"amount":"2500.00"},{"destination":partner_id,"amount":"2000.00"},{"destination":"shared","amount":"500.00"}]})).await;
    let people_path = format!("budgets/{}/people", plan["id"].as_str().unwrap());
    let tracking_path = format!("budgets/{}/tracking", plan["id"].as_str().unwrap());
    for client in [&owner, &partner_client] {
        let people = client.call("GET", &people_path, json!({}), None, None).await;
        assert_eq!(people.0, StatusCode::OK, "{}", people.1);
        assert_eq!(people.1["total_spent"], "4300.00");
        let rows = people.1["data"].as_array().unwrap();
        let used = |key: &str| rows.iter().find(|row| row["destination"] == key).unwrap()["spent"].clone();
        assert_eq!(used(&owner_id), "2000.00");
        assert_eq!(used(&partner_id), "2000.00");
        assert_eq!(used("unassigned"), "300.00");
        assert_eq!(rows.iter().find(|row| row["destination"] == owner_id).unwrap()["remaining"], "500.00");
        assert_eq!(rows.iter().find(|row| row["destination"] == partner_id).unwrap()["remaining"], "0.00");
        assert_eq!(client.call("GET", &tracking_path, json!({}), None, None).await.1["data"][0]["actual"], people.1["total_spent"]);
    }
    let private_account = owner.account("Private bank", "bank").await;
    let mut private_purchase = transaction("expense", "100.00", &private_account, &groceries, "family");
    private_purchase["allocations"][0]["budget_destination"] = json!("shared");
    owner.create("transactions", private_purchase).await;
    let owner_people = owner.call("GET", &people_path, json!({}), None, None).await.1;
    let partner_people = partner_client.call("GET", &people_path, json!({}), None, None).await.1;
    assert_eq!(owner_people["total_spent"], "4400.00");
    assert_eq!(partner_people["total_spent"], "4300.00");
    assert_eq!(partner_people["meta"]["visibility"], "authorized_accounts_only");
    assert_eq!(partner_people["data"].as_array().unwrap().iter().find(|row| row["destination"] == "shared").unwrap()["spent"], "0.00");
    let mut refund = transaction("refund", "500.00", &account, &groceries, "family");
    refund["allocations"][0]["budget_destination"] = json!(owner_id);
    owner.create("transactions", refund).await;
    let after_refund = partner_client.call("GET", &people_path, json!({}), None, None).await.1;
    assert_eq!(after_refund["total_spent"], "3800.00");
    assert_eq!(after_refund["data"].as_array().unwrap().iter().find(|row| row["destination"] == owner_id).unwrap()["spent"], "1500.00");
    let allocations_path = format!("budgets/{}/allocations",plan["id"].as_str().unwrap());
    let partner_allocations = partner_client.call("GET",&allocations_path,json!({}),None,None).await.1;
    assert_eq!(partner_allocations["data"].as_array().unwrap().len(),4);
    assert!(partner_allocations["data"].as_array().unwrap().iter().any(|row| row["event_type"] == "refund" && row["amount"] == "-500.00" && row["destination"] == owner_id));
    assert!(!partner_allocations["data"].as_array().unwrap().iter().any(|row| row["destination"] == "shared"));
    assert_eq!(owner.call("GET",&allocations_path,json!({}),None,None).await.1["data"].as_array().unwrap().len(),5);
    let selected = partner_client.call("GET",&format!("{allocations_path}?destination={partner_id}&category_id={}",groceries["id"].as_str().unwrap()),json!({}),None,None).await.1;
    assert_eq!(selected["data"].as_array().unwrap().len(),1);
    assert_eq!(selected["data"][0]["amount"],"2000.00");
    let matrix_path = format!("budgets/{}/matrix",plan["id"].as_str().unwrap());
    let partner_matrix = partner_client.call("GET",&matrix_path,json!({}),None,None).await.1;
    assert_eq!(partner_matrix["total_spent"],"3800.00");
    assert_eq!(partner_matrix["data"].as_array().unwrap().len(),3);
    assert_eq!(owner.call("GET",&matrix_path,json!({}),None,None).await.1["total_spent"],"3900.00");
    let member_matrix = partner_client.call("GET",&format!("{matrix_path}?destination={partner_id}"),json!({}),None,None).await.1;
    assert_eq!(member_matrix["total_spent"],"2000.00");
    assert_eq!(member_matrix["data"].as_array().unwrap().len(),1);
    assert_eq!(member_matrix["data"][0]["category_id"],groceries["id"]);
    assert_eq!(member_matrix["data"][0]["spent"],selected["data"][0]["amount"]);
    let category_matrix = partner_client.call("GET",&format!("{matrix_path}?category_id={}",groceries["id"].as_str().unwrap()),json!({}),None,None).await.1;
    assert_eq!(category_matrix["total_spent"],partner_matrix["total_spent"]);
    let intersection = partner_client.call("GET",&format!("{matrix_path}?destination={partner_id}&category_id={}",groceries["id"].as_str().unwrap()),json!({}),None,None).await.1;
    assert_eq!(intersection["total_spent"],"2000.00");
    let first_page = partner_client.call("GET",&format!("{allocations_path}?limit=2"),json!({}),None,None).await.1;
    let cursor = first_page["page"]["next_cursor"].as_str().unwrap();
    let second_page = partner_client.call("GET",&format!("{allocations_path}?limit=2&cursor={cursor}"),json!({}),None,None).await.1;
    assert_eq!(second_page["data"].as_array().unwrap().len(),2);
    let mut uncategorized = transaction("expense", "25.00", &account, &groceries, "family");
    uncategorized["allocations"][0]["category_id"] = Value::Null;
    uncategorized["allocations"][0]["budget_destination"] = json!("unassigned");
    owner.create("transactions", uncategorized).await;
    let unknown_matrix = partner_client.call("GET",&format!("{matrix_path}?category_id=uncategorized"),json!({}),None,None).await.1;
    assert_eq!(unknown_matrix["total_spent"],"25.00");
    let unknown_allocations = partner_client.call("GET",&format!("{allocations_path}?category_id=uncategorized"),json!({}),None,None).await.1;
    assert_eq!(unknown_allocations["data"].as_array().unwrap().len(),1);
    assert!(unknown_allocations["data"][0]["category_id"].is_null());
    let copied = owner.call("POST", &format!("budgets/{}/copy",plan["id"].as_str().unwrap()),json!({"month":"2026-10"}),Some("copy-people-limits"),Some(1)).await;
    assert_eq!(copied.0, StatusCode::CREATED, "{}", copied.1);
    assert_eq!(copied.1["people_limits"], plan["people_limits"]);
    let mismatched = owner.call("POST", "budgets", json!({"month":"2026-11","scope":"family","currency":"INR","expected_income":"100.00","lines":[{"category_id":groceries["id"],"amount":"100.00"}],"people_limits":[{"destination":"shared","amount":"99.00"}]}),Some("mismatched-people-limits"),None).await;
    assert_eq!(mismatched.0, StatusCode::BAD_REQUEST);
    let mut invalid = transaction("expense", "1.00", &account, &groceries, "family");
    invalid["allocations"][0]["budget_destination"] = json!("not-a-member");
    assert_eq!(owner.call("POST", "transactions", invalid, Some("invalid-destination"), None).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn personal_budget_people_uses_the_existing_plan_limit() {
    let (client, _) = setup().await;
    let account = client.account("Private bank", "bank").await;
    let category = client.category("Food", "expense").await;
    client.transaction("expense", "30.00", &account, &category, "personal").await;
    let plan = client.create("budgets", json!({"month":"2026-09","scope":"personal","currency":"INR","expected_income":"100.00","lines":[{"category_id":category["id"],"amount":"50.00"}]})).await;
    let result = client.call("GET", &format!("budgets/{}/people",plan["id"].as_str().unwrap()),json!({}),None,None).await;
    assert_eq!(result.0, StatusCode::OK, "{}", result.1);
    assert_eq!(result.1["total_spent"], "30.00");
    assert_eq!(result.1["data"][0]["allowance"], "50.00");
    assert_eq!(result.1["data"][0]["remaining"], "20.00");
}

#[tokio::test]
async fn pooled_budget_line_counts_descendants_once_and_previews_mode_changes() {
    let (client, _) = setup().await;
    let account = client.account("Bank", "bank").await;
    let food = client.category("Food", "expense").await;
    let groceries = client.create("categories",json!({"name":"Groceries","kind":"expense","parent_id":food["id"]})).await;
    let produce = client.create("categories",json!({"name":"Produce","kind":"expense","parent_id":groceries["id"]})).await;
    let plan = client.create("budgets",json!({"month":"2026-09","scope":"personal","currency":"INR","expected_income":"1000.00","lines":[{"category_id":food["id"],"amount":"1000.00"}]})).await;
    for (kind, amount, category) in [("expense","50.00",&food),("expense","500.00",&groceries),("expense","250.00",&produce),("refund","100.00",&groceries)] {
        client.create("transactions",transaction(kind,amount,&account,category,"personal")).await;
    }
    client.create("planned-items",json!({"title":"Produce order","due_date":"2026-09-20","amount":"200.00","currency":"INR","category_id":produce["id"],"visibility":"private","budget_commitment":true})).await;
    let root = format!("budgets/{}",plan["id"].as_str().unwrap());
    let before = client.call("GET",&format!("{root}/tracking"),json!({}),None,None).await.1;
    assert_eq!(before["data"][0]["actual"],"50.00");
    assert_eq!(before["unbudgeted"],"650.00");
    assert_eq!(before["unbudgeted_committed"],"200.00");
    let proposal = json!({"lines":[{"category_id":food["id"],"amount":"1000.00","mode":"pooled"}]});
    let preview = client.call("POST",&format!("{root}/plan-preview"),proposal,Some("pool-preview"),Some(1)).await;
    assert_eq!(preview.0,StatusCode::OK,"{}",preview.1);
    assert_eq!(preview.1["total_allowance_delta"],"0.00");
    assert_eq!(preview.1["category_changes"][0]["before_mode"],"exact");
    assert_eq!(preview.1["category_changes"][0]["after_mode"],"pooled");
    let amended = client.call("POST",&format!("{root}/amendments"),json!({"proposal":preview.1["proposal"],"preview_hash":preview.1["preview_hash"],"reason":"Pool food subcategories"}),Some("pool-amendment"),Some(1)).await;
    assert_eq!(amended.0,StatusCode::OK,"{}",amended.1);
    let tracking = client.call("GET",&format!("{root}/tracking"),json!({}),None,None).await.1;
    assert_eq!(tracking["data"][0]["mode"],"pooled");
    assert_eq!(tracking["data"][0]["actual"],"700.00");
    assert_eq!(tracking["data"][0]["committed"],"200.00");
    assert_eq!(tracking["data"][0]["available_after_commitments"],"100.00");
    assert_eq!(tracking["unbudgeted"],"0.00");
    assert_eq!(tracking["unbudgeted_committed"],"0.00");
    let pool_query = format!("line_category_id={}",food["id"].as_str().unwrap());
    let allocations = client.call("GET",&format!("{root}/allocations?{pool_query}"),json!({}),None,None).await.1;
    assert_eq!(allocations["data"].as_array().unwrap().len(),4);
    let matrix = client.call("GET",&format!("{root}/matrix?{pool_query}"),json!({}),None,None).await.1;
    assert_eq!(matrix["total_spent"],tracking["data"][0]["actual"]);
    assert_eq!(matrix["data"].as_array().unwrap().len(),3);
    assert_eq!(client.call("GET",&format!("{root}/matrix?{pool_query}&category_id={}",produce["id"].as_str().unwrap()),json!({}),None,None).await.0,StatusCode::BAD_REQUEST);
    let conflict = client.call("POST",&format!("{root}/plan-preview"),json!({"lines":[{"category_id":food["id"],"amount":"900.00","mode":"pooled"},{"category_id":groceries["id"],"amount":"100.00"}]}),Some("overlap-preview"),Some(2)).await;
    assert_eq!(conflict.0,StatusCode::BAD_REQUEST);
    assert_eq!(client.call("POST","budgets",json!({"month":"2026-10","scope":"personal","currency":"INR","expected_income":"1000.00","lines":[{"category_id":food["id"],"amount":"900.00","mode":"pooled"},{"category_id":groceries["id"],"amount":"100.00"}]}),Some("overlap-create"),None).await.0,StatusCode::BAD_REQUEST);
    assert_eq!(client.call("POST","budgets",json!({"month":"2026-11","scope":"personal","currency":"INR","expected_income":"1000.00","lines":[{"category_id":food["id"],"amount":"1000.00","mode":12}]}),Some("invalid-pool-mode"),None).await.0,StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn posted_commitment_replaces_planned_amount_and_unmatch_restores_it() {
    let (client, _) = setup().await;
    let account = client.account("Bank", "bank").await;
    let category = client.category("Rent", "expense").await;
    let plan = client.create("budgets", json!({"month":"2026-09","scope":"personal","currency":"INR","expected_income":"5000.00","lines":[{"category_id":category["id"],"amount":"5000.00"}]})).await;
    let item = client.create("planned-items",json!({"title":"September rent","due_date":"2026-09-15","amount":"2000.00","currency":"INR","category_id":category["id"],"account_id":account["id"],"visibility":"private","budget_commitment":true})).await;
    let tracking_path = format!("budgets/{}/tracking",plan["id"].as_str().unwrap());
    let commitments_path = format!("budgets/{}/commitments",plan["id"].as_str().unwrap());
    let before = client.call("GET",&tracking_path,json!({}),None,None).await.1;
    assert_eq!(before["data"][0]["actual"],"0.00");
    assert_eq!(before["data"][0]["committed"],"2000.00");
    assert_eq!(before["available_after_commitments"],"3000.00");
    let people_path = format!("budgets/{}/people",plan["id"].as_str().unwrap());
    let people_before = client.call("GET",&people_path,json!({}),None,None).await.1;
    assert_eq!(people_before["total_committed"],"2000.00");
    assert_eq!(people_before["data"][0]["available_after_commitments"],"3000.00");
    let transaction = client.transaction("expense","2000.00",&account,&category,"personal").await;
    let forecast_path = format!("budgets/{}/forecast",plan["id"].as_str().unwrap());
    let possible_duplicate = client.call("GET",&forecast_path,json!({}),None,None).await.1;
    assert!(possible_duplicate["quality_flags"].as_array().unwrap().contains(&json!("possible_unmatched_payment")));
    let match_path = format!("planned-items/{}/match",item["id"].as_str().unwrap());
    let matched = client.call("POST",&match_path,json!({"transaction_id":transaction["id"],"reason":"September rent posted"}),Some("match-rent"),Some(1)).await;
    assert_eq!(matched.0,StatusCode::OK,"{}",matched.1);
    let after = client.call("GET",&tracking_path,json!({}),None,None).await.1;
    assert_eq!(after["data"][0]["actual"],"2000.00");
    assert_eq!(after["data"][0]["committed"],"0.00");
    assert_eq!(after["available_after_commitments"],"3000.00");
    let people_after = client.call("GET",&people_path,json!({}),None,None).await.1;
    assert_eq!(people_after["data"][0]["spent"],"2000.00");
    assert_eq!(people_after["total_committed"],"0.00");
    assert_eq!(people_after["data"][0]["available_after_commitments"],"3000.00");
    let cleared = client.call("GET",&forecast_path,json!({}),None,None).await.1;
    assert!(!cleared["quality_flags"].as_array().unwrap().contains(&json!("possible_unmatched_payment")));
    assert_eq!(client.call("GET",&commitments_path,json!({}),None,None).await.1["data"][0]["state"],"posted");
    let duplicate = client.create("planned-items",json!({"title":"Second rent reminder","due_date":"2026-09-16","amount":"2000.00","currency":"INR","category_id":category["id"],"visibility":"private","budget_commitment":true})).await;
    let duplicate_path = format!("planned-items/{}/match",duplicate["id"].as_str().unwrap());
    assert_eq!(client.call("POST",&duplicate_path,json!({"transaction_id":transaction["id"],"reason":"Duplicate match"}),Some("duplicate-rent-match"),Some(1)).await.0,StatusCode::CONFLICT);
    assert_eq!(client.call("GET",&tracking_path,json!({}),None,None).await.1["total_committed"],"2000.00");
    let unmapped = client.call("DELETE",&match_path,json!({"reason":"Wrong bill"}),None,Some(2)).await;
    assert_eq!(unmapped.0,StatusCode::NO_CONTENT,"{}",unmapped.1);
    assert_eq!(client.call("GET",&tracking_path,json!({}),None,None).await.1["data"][0]["committed"],"4000.00");
    assert_eq!(client.call("POST",&match_path,json!({"transaction_id":transaction["id"],"reason":"Confirmed rent payment"}),Some("rematch-rent"),Some(3)).await.0,StatusCode::OK);
    let transaction_path = format!("transactions/{}",transaction["id"].as_str().unwrap());
    assert_eq!(client.call("DELETE",&transaction_path,json!({"reason":"Payment was reversed"}),None,Some(transaction["revision"].as_i64().unwrap())).await.0,StatusCode::NO_CONTENT);
    let reviewed = client.call("GET",&commitments_path,json!({}),None,None).await.1;
    assert_eq!(reviewed["data"][0]["state"],"needs_review");
    assert_eq!(reviewed["data"][0]["committed"],"2000.00");
}

#[tokio::test]
async fn forecast_explains_current_rate_and_excludes_matched_bills() {
    let (client, _) = setup().await;
    let today = Utc::now().with_timezone(&chrono_tz::Asia::Kolkata).date_naive();
    let month = format!("{:04}-{:02}", today.year(), today.month());
    let first = format!("{month}-01");
    let account = client.account("Bank", "bank").await;
    let category = client.category("Food", "expense").await;
    let plan = client.create("budgets", json!({"month":month,"scope":"personal","currency":"INR","expected_income":"1000.00","lines":[{"category_id":category["id"],"amount":"1000.00"}]})).await;
    let expense = |amount: &str| {
        let mut value = transaction("expense", amount, &account, &category, "personal");
        value["effective_date"] = json!(first);
        value
    };
    client.create("transactions", expense("100.00")).await;
    let bill = client.create("transactions", expense("50.00")).await;
    let item = client.create("planned-items",json!({"title":"Known bill","due_date":first,"amount":"50.00","currency":"INR","category_id":category["id"],"visibility":"private","budget_commitment":true})).await;
    let path = format!("planned-items/{}/match",item["id"].as_str().unwrap());
    assert_eq!(client.call("POST",&path,json!({"transaction_id":bill["id"],"reason":"Known bill posted"}),Some("forecast-match"),Some(1)).await.0,StatusCode::OK);
    let forecast_path = format!("budgets/{}/forecast",plan["id"].as_str().unwrap());
    let forecast = client.call("GET",&forecast_path,json!({}),None,None).await;
    assert_eq!(forecast.0,StatusCode::OK,"{}",forecast.1);
    assert_eq!(forecast.1["spent"],"150.00");
    assert_eq!(forecast.1["unmatched_commitments"],"0.00");
    assert_eq!(forecast.1["elapsed_variable_spending"],"100.00");
    assert_eq!(forecast.1["formula_version"],"current_rate_v1");
    if today.day() < 8 {
        assert_eq!(forecast.1["status"],"unavailable");
        assert!(forecast.1["forecast_headroom"].is_null());
    } else {
        assert_eq!(forecast.1["status"],"limited_history");
        assert!(forecast.1["forecast_headroom"].as_str().is_some());
    }
}

#[tokio::test]
async fn cursor_pages_are_stable_and_reject_changed_snapshots() {
    let (client, _) = setup().await;
    let bank = client.account("Bank", "bank").await;
    let category = client.category("Food", "expense").await;
    for amount in ["1.00", "2.00", "3.00"] {
        client
            .transaction("expense", amount, &bank, &category, "personal")
            .await;
    }
    let first = client
        .call("GET", "transactions?limit=2", json!({}), None, None)
        .await
        .1;
    let cursor = first["page"]["next_cursor"].as_str().unwrap();
    let path = format!("transactions?limit=2&cursor={cursor}");
    let second = client.call("GET", &path, json!({}), None, None).await.1;
    assert_eq!(second["data"].as_array().unwrap().len(), 1);
    assert!(second["page"].get("next_cursor").is_none());
    assert_ne!(second["data"][0]["id"], first["data"][0]["id"]);
    client
        .transaction("expense", "4.00", &bank, &category, "personal")
        .await;
    assert_eq!(
        client.call("GET", &path, json!({}), None, None).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        client
            .call(
                "GET",
                "transactions?sort=sql-injection",
                json!({}),
                None,
                None
            )
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn limits_contract_and_unknown_api_never_fall_back_to_html() {
    let (client, _) = setup().await;
    let public = Client {
        cookie: String::new(),
        csrf: String::new(),
        ..client.clone()
    };
    assert_eq!(
        public.call("GET", "unknown", json!({}), None, None).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        public
            .call("GET", "accounts", json!({}), None, None)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client.call("GET", "imports", json!({}), None, None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        client
            .call("GET", "imports/a/nonsense", json!({}), None, None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    let spec = public
        .call("GET", "openapi.json", json!({}), None, None)
        .await
        .1;
    assert_eq!(spec["openapi"], "3.1.0");
    assert_eq!(
        spec["paths"]["/transactions"]["post"]["x-implemented"],
        true
    );
    assert_eq!(spec["paths"]["/imports"]["post"]["x-implemented"], true);
    assert_eq!(
        client
            .call(
                "POST",
                "accounts",
                json!({"name":"x".repeat(1024*1024)}),
                Some("oversized"),
                None
            )
            .await
            .0,
        StatusCode::PAYLOAD_TOO_LARGE
    );
}

#[tokio::test]
async fn persistent_database_reopens_and_migrations_are_repeatable() {
    let dir = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}", dir.path().join("test.sqlite").display());
    let pool = connect(&url).await.unwrap();
    let client = Client {
        app: router(
            AppState {
                pool: pool.clone(),
                secure_cookies: true,
            },
            Path::new("../web"),
        ),
        cookie: String::new(),
        csrf: String::new(),
    };
    assert_eq!(
        client
            .call(
                "POST",
                "auth/bootstrap",
                setup_body(),
                Some("bootstrap"),
                None
            )
            .await
            .0,
        StatusCode::CREATED
    );
    drop(client);
    pool.close().await;
    let reopened = connect(&url).await.unwrap();
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM households")
        .fetch_one(&reopened)
        .await
        .unwrap();
    assert_eq!(count, 1);
    let foreign_keys: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
        .fetch_one(&reopened)
        .await
        .unwrap();
    assert_eq!(foreign_keys, 1);
    let mode: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(&reopened)
        .await
        .unwrap();
    assert_eq!(mode, "wal");
}

#[tokio::test]
async fn known_balance_today_projects_backward_across_earlier_activity() {
    let (client, _) = setup().await;
    let food = client.category("Food", "expense").await;
    for (subtype, today, expected_before, expected_after) in [
        ("bank", "700.00", "1000.00", "900.00"),
        ("credit_card", "700.00", "400.00", "500.00"),
    ] {
        let account = client.create("accounts", json!({"name":subtype,"subtype":subtype,"currency":"INR","timezone":"Asia/Kolkata","opening_balance":{"amount":today,"as_of":"2026-09-30T23:59:00+05:30"}})).await;
        for (amount, at) in [
            ("100.00", "2026-09-15T10:00:00+05:30"),
            ("200.00", "2026-09-20T10:00:00+05:30"),
        ] {
            let mut event = transaction("expense", amount, &account, &food, "personal");
            event["effective_at"] = json!(at);
            event["effective_date"] = json!(&at[..10]);
            client.create("transactions", event).await;
        }
        let id = account["id"].as_str().unwrap();
        let balance = |date: &str| format!("accounts/{id}/balance-at?as_of={date}");
        let before = client
            .call(
                "GET",
                &balance("2026-09-14T12%3A00%3A00%2B05%3A30"),
                json!({}),
                None,
                None,
            )
            .await;
        let after = client
            .call(
                "GET",
                &balance("2026-09-15T12%3A00%3A00%2B05%3A30"),
                json!({}),
                None,
                None,
            )
            .await;
        assert_eq!(before.1["amount"], expected_before);
        assert_eq!(after.1["amount"], expected_after);
        assert_eq!(before.1["source"], "opening_balance");
        let ledger = client
            .call(
                "GET",
                &format!("accounts/{id}/ledger"),
                json!({}),
                None,
                None,
            )
            .await
            .1;
        let rows = ledger["data"].as_array().unwrap();
        assert!(rows.iter().any(|r| r["transaction_id"].is_string()
            && r["effective_date"] == "2026-09-15"
            && r["balance_after"] == expected_after
            && r["computed_from_start"] == expected_after));
    }
}

#[tokio::test]
async fn balance_checks_use_exact_cutoffs_and_preserve_stale_snapshots() {
    let (client, _) = setup().await;
    let bank=client.create("accounts",json!({"name":"Bank","subtype":"bank","currency":"INR","timezone":"Asia/Kolkata","opening_balance":{"amount":"1000.00","as_of":"2026-09-01T00:00:00+05:30"}})).await;
    let category = client.category("Food", "expense").await;
    let mut before = transaction("expense", "100.00", &bank, &category, "personal");
    before["effective_at"] = json!("2026-09-15T10:00:00+05:30");
    let first = client.create("transactions", before).await;
    let mut after = transaction("expense", "200.00", &bank, &category, "personal");
    after["effective_at"] = json!("2026-09-15T18:00:00+05:30");
    client.create("transactions", after).await;
    let path = format!("accounts/{}/balance-checks", bank["id"].as_str().unwrap());
    let check=client.call("POST",&path,json!({"amount":"890.00","as_of":"2026-09-15T12:00:00+05:30","timezone":"Asia/Kolkata","basis":"posted"}),Some("check"),Some(1)).await;
    assert_eq!(check.0, StatusCode::CREATED, "{}", check.1);
    assert_eq!(check.1["calculated"], "900.00");
    assert_eq!(check.1["variance"], "-10.00");
    let changed=client.call("PATCH",&format!("transactions/{}",first["id"].as_str().unwrap()),json!({"amount":"110.00","movements":[{"account_id":bank["id"],"amount":"-110.00"}],"allocations":[{"category_id":category["id"],"amount":"110.00","scope":"personal"}]}),None,Some(1)).await;
    assert_eq!(changed.0, StatusCode::OK);
    let history = client.call("GET", &path, json!({}), None, None).await.1;
    assert_eq!(history["data"][0]["stale"], true);
    assert_eq!(history["data"][0]["calculated"], "900.00");
    assert_eq!(history["data"][0]["variance"], "-10.00");
    let statement = client
        .call(
            "GET",
            &format!(
                "accounts/{}/statements?month=2026-09",
                bank["id"].as_str().unwrap()
            ),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(statement.0, StatusCode::OK);
    assert_eq!(statement.1["closing"]["amount"], "690.00");
    assert_eq!(statement.1["statement"], Value::Null);
}

#[tokio::test]
async fn starting_balance_and_manual_checks_can_be_corrected_and_removed() {
    let (client, pool) = setup().await;
    let account = client.account("Bank", "bank").await;
    let category = client.category("Food", "expense").await;
    let mut event = transaction("expense", "100.00", &account, &category, "personal");
    event["effective_at"] = json!("2026-09-15T10:00:00+05:30");
    client.create("transactions", event).await;
    let account_id = account["id"].as_str().unwrap();
    let path = format!("accounts/{account_id}/balance-checks");
    let check = client.call("POST",&path,json!({"amount":"890.00","as_of":"2026-09-16T12:00:00+05:30","timezone":"Asia/Kolkata","basis":"posted"}),Some("manual-check"),Some(1)).await;
    assert_eq!(check.0, StatusCode::CREATED, "{}", check.1);
    assert!(check.1["variance"].is_null());
    let invalid = client
        .call(
            "PATCH",
            &format!("accounts/{account_id}"),
            json!({"opening_balance":{"amount":"1000.00","as_of":"2026-09-16T00:00:00+05:30"}}),
            None,
            Some(2),
        )
        .await;
    assert_eq!(invalid.0, StatusCode::OK, "{}", invalid.1);
    let dated = client
        .call(
            "GET",
            &format!("accounts/{account_id}/ledger"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    let rows = dated["data"].as_array().unwrap();
    assert!(
        rows.iter()
            .any(|r| r["event_type"] == "opening_balance" && r["effective_date"] == "2026-09-16")
    );
    assert!(rows.iter().any(|r| r["transaction_id"].is_string()
        && r["effective_date"] == "2026-09-15"
        && r["computed_from_start"] == "1000.00"));
    let opening = client
        .call(
            "PATCH",
            &format!("accounts/{account_id}"),
            json!({"opening_balance":{"amount":"1000.00","as_of":"2026-09-01T00:00:00+05:30"}}),
            None,
            Some(3),
        )
        .await;
    assert_eq!(opening.0, StatusCode::OK, "{}", opening.1);
    let history = client.call("GET", &path, json!({}), None, None).await.1;
    assert_eq!(history["data"][0]["current_calculated"], "900.00");
    assert_eq!(history["data"][0]["current_variance"], "-10.00");
    let current = client
        .call(
            "GET",
            &format!("accounts/{account_id}"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(current["balance"]["source"], "balance_check");
    assert_eq!(current["balance"]["amount"], "890.00");
    let session = client
        .create(
            "reconciliation/sessions",
            json!({"account_id":account_id,"month":"2026-09"}),
        )
        .await;
    let session_path = format!(
        "reconciliation/sessions/{}",
        session["id"].as_str().unwrap()
    );
    let review = client
        .call("GET", &session_path, json!({}), None, None)
        .await
        .1;
    assert_eq!(review["current"]["balance_check_unresolved_count"], 1);
    let check_id = check.1["id"].as_str().unwrap();
    let item_path = format!("{path}/{check_id}");
    let edited = client
        .call(
            "PATCH",
            &item_path,
            json!({"amount":"900.00"}),
            None,
            Some(1),
        )
        .await;
    assert_eq!(edited.0, StatusCode::OK, "{}", edited.1);
    assert_eq!(edited.1["variance"], "0.00");
    let review = client
        .call("GET", &session_path, json!({}), None, None)
        .await
        .1;
    assert_eq!(review["current"]["balance_check_unresolved_count"], 0);
    let stale = client
        .call(
            "PATCH",
            &item_path,
            json!({"amount":"905.00"}),
            None,
            Some(1),
        )
        .await;
    assert_eq!(stale.0, StatusCode::CONFLICT);
    let removed = client
        .call("DELETE", &item_path, json!({}), None, Some(2))
        .await;
    assert_eq!(removed.0, StatusCode::NO_CONTENT, "{}", removed.1);
    let history = client.call("GET", &path, json!({}), None, None).await.1;
    assert_eq!(history["data"][0]["voided"], true);
    let account = client
        .call(
            "GET",
            &format!("accounts/{account_id}"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(account["balance"]["source"], "opening_balance");
    assert_eq!(account["balance"]["amount"], "900.00");
    let audit: Vec<String> =
        sqlx::query_scalar("SELECT action FROM audit_events WHERE resource_id=? ORDER BY id")
            .bind(check_id)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(audit.contains(&"balance_check_corrected".to_string()));
    assert!(audit.contains(&"balance_check_removed".to_string()));
}

#[tokio::test]
async fn transaction_account_type_filters_and_extra_analytics_reports() {
    let (client, _) = setup().await;
    let bank = client.account("Bank", "bank").await;
    let cash = client.account("Wallet", "cash").await;
    let food = client.category("Food", "expense").await;
    let dining = client
        .create(
            "categories",
            json!({"name":"Dining","kind":"expense","parent_id":food["id"]}),
        )
        .await;
    let salary = client.category("Salary", "income").await;
    client
        .transaction("expense", "25.00", &bank, &dining, "personal")
        .await;
    client
        .transaction("income", "100.00", &cash, &salary, "personal")
        .await;
    client.create("transactions",json!({"event_type":"transfer","amount":"10.00","currency":"INR","effective_date":"2026-09-15","description":"Move cash","movements":[{"account_id":bank["id"],"amount":"-10.00"},{"account_id":cash["id"],"amount":"10.00"}],"allocations":[]})).await;
    let count = |value: &Value| value["data"].as_array().unwrap().len();
    let bank_expense = client
        .call(
            "GET",
            &format!(
                "transactions?account_id={}&account_type=bank&event_type=expense",
                bank["id"].as_str().unwrap()
            ),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(count(&bank_expense.1), 1);
    let cash_expense = client
        .call(
            "GET",
            "transactions?account_type=cash&event_type=expense",
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(count(&cash_expense.1), 0);
    let cash_transfer = client
        .call(
            "GET",
            "transactions?account_type=cash&event_type=transfer",
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(count(&cash_transfer.1), 1);
    let invalid = client
        .call(
            "GET",
            "transactions?account_type=unknown",
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(invalid.0, StatusCode::BAD_REQUEST);
    let query = "scope=personal&from=2026-09-01&to=2026-10-01&currency=INR";
    let income = client
        .call(
            "GET",
            &format!("analytics/income-categories?{query}"),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(income.1["data"][0]["id"], salary["id"]);
    assert_eq!(income.1["data"][0]["amount"], "100.00");
    let types = client
        .call(
            "GET",
            &format!("analytics/types?{query}"),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(count(&types.1), 3);
    assert!(
        types.1["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["event_type"] == "transfer" && v["amount"] == "10.00")
    );
}

#[tokio::test]
async fn dated_check_recomputes_ledger_in_both_directions_and_month_filters() {
    let (client, _) = setup().await;
    let bank = client.account("Bank", "bank").await;
    let category = client.category("Food", "expense").await;
    let mut early = transaction("expense", "100.00", &bank, &category, "personal");
    early["effective_at"] = json!("2026-09-15T10:00:00+05:30");
    let early = client.create("transactions", early).await;
    let mut late = transaction("expense", "50.00", &bank, &category, "personal");
    late["effective_at"] = json!("2026-09-15T18:00:00+05:30");
    let late = client.create("transactions", late).await;
    let account_id = bank["id"].as_str().unwrap();
    let unknown = client
        .call(
            "GET",
            &format!("accounts/{account_id}/ledger"),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(unknown.1["data"][0]["balance_after"], Value::Null);
    let check = client.call("POST", &format!("accounts/{account_id}/balance-checks"),
        json!({"amount":"900.00","basis":"posted","as_of":"2026-09-15T12:00:00+05:30","timezone":"Asia/Kolkata"}), Some("dated-anchor"), Some(1)).await;
    assert_eq!(check.0, StatusCode::CREATED, "{}", check.1);
    let before = client
        .call(
            "GET",
            &format!("accounts/{account_id}/balance-at?as_of=2026-09-15T09%3A00%3A00%2B05%3A30"),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(before.1["amount"], "1000.00");
    assert_eq!(before.1["source"], "balance_check");
    let ledger = client
        .call(
            "GET",
            &format!("accounts/{account_id}/ledger?from=2026-09-01&to=2026-10-01"),
            json!({}),
            None,
            None,
        )
        .await;
    let transaction_rows: Vec<_> = ledger.1["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["transaction_id"].is_string())
        .collect();
    assert_eq!(transaction_rows[0]["transaction_id"], late["id"]);
    assert_eq!(transaction_rows[0]["balance_after"], "850.00");
    assert_eq!(transaction_rows[1]["transaction_id"], early["id"]);
    assert_eq!(transaction_rows[1]["balance_after"], "900.00");
    assert!(
        ledger.1["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["event_type"] == "balance_check")
    );
    let october = client
        .call(
            "GET",
            &format!("accounts/{account_id}/ledger?from=2026-10-01&to=2026-11-01"),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(october.1["data"].as_array().unwrap().len(), 0);
    let september_transactions = client
        .call(
            "GET",
            "transactions?from=2026-09-01&to=2026-10-01",
            json!({}),
            None,
            None,
        )
        .await;
    let october_transactions = client
        .call(
            "GET",
            "transactions?from=2026-10-01&to=2026-11-01",
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(
        september_transactions.1["data"].as_array().unwrap().len(),
        2
    );
    assert_eq!(october_transactions.1["data"].as_array().unwrap().len(), 0);
    let account = client
        .call(
            "GET",
            &format!("accounts/{account_id}"),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(account.1["balance"]["amount"], "850.00");
}

#[tokio::test]
async fn ledger_exposes_starting_balance_calculation_for_check_comparison() {
    let (client, _) = setup().await;
    let bank = client.create("accounts", json!({"name":"Bank","subtype":"bank","currency":"INR","opening_balance":{"amount":"1000.00","as_of":"2026-09-01T00:00:00+05:30"}})).await;
    let food = client.category("Food", "expense").await;
    client
        .transaction("expense", "100.00", &bank, &food, "personal")
        .await;
    let account_id = bank["id"].as_str().unwrap();
    let check = client.call("POST", &format!("accounts/{account_id}/balance-checks"), json!({"amount":"950.00","basis":"posted","as_of":"2026-09-30T23:59:00+05:30","timezone":"Asia/Kolkata"}), Some("check-gap"), Some(1)).await;
    assert_eq!(check.0, StatusCode::CREATED, "{}", check.1);
    assert_eq!(check.1["variance"], "50.00");
    let after_check = client.call("GET", &format!("accounts/{account_id}/balance-at?as_of=2026-10-01T00%3A00%3A00%2B05%3A30"), json!({}), None, None).await;
    assert_eq!(after_check.1["amount"], "950.00");
    assert_eq!(after_check.1["calculated_from_start"], "900.00");
    assert_eq!(after_check.1["movements_from_start"], "-100.00");
    let checks = client.call("GET", &format!("accounts/{account_id}/balance-checks"), json!({}), None, None).await;
    assert_eq!(checks.1["data"][0]["current_signed_movements"], "-100.00");
    let ledger = client
        .call(
            "GET",
            &format!("accounts/{account_id}/ledger"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    let rows = ledger["data"].as_array().unwrap();
    let transaction = rows
        .iter()
        .find(|r| r["transaction_id"].is_string())
        .unwrap();
    assert_eq!(transaction["computed_from_start"], "900.00");
    assert_eq!(transaction["balance_after"], "900.00");
    assert_eq!(transaction["balance_source"], "opening_balance");
    assert!(rows.iter().any(|r| r["event_type"] == "opening_balance"));
    assert!(
        rows.iter()
            .any(|r| r["event_type"] == "balance_check" && r["balance_after"] == "950.00")
    );
}

#[tokio::test]
async fn card_purchases_increase_debt_and_unknown_openings_remain_unknown() {
    let (client, _) = setup().await;
    let card=client.create("accounts",json!({"name":"Card","subtype":"credit_card","currency":"INR","opening_balance":{"amount":"1000.00","as_of":"2026-09-01T00:00:00+05:30"}})).await;
    let category = client.category("Food", "expense").await;
    client
        .transaction("expense", "250.00", &card, &category, "personal")
        .await;
    let path = format!("accounts/{}/balance-checks", card["id"].as_str().unwrap());
    let check=client.call("POST",&path,json!({"amount":"1250.00","basis":"current","as_of":"2026-09-30T23:59:59+05:30","timezone":"Asia/Kolkata"}),Some("card-check"),Some(1)).await;
    assert_eq!(check.0, StatusCode::CREATED, "{}", check.1);
    assert_eq!(check.1["calculated"], "1250.00");
    assert_eq!(check.1["variance"], "0.00");
    let cash = client.account("Cash", "cash").await;
    let unknown=client.call("POST",&format!("accounts/{}/balance-checks",cash["id"].as_str().unwrap()),json!({"amount":"10.00","basis":"cash_count","as_of":"2026-09-30T23:59:59+05:30","timezone":"Asia/Kolkata"}),Some("cash-check"),Some(1)).await;
    assert_eq!(unknown.0, StatusCode::CREATED);
    assert_eq!(unknown.1["calculated"], Value::Null);
    assert_eq!(unknown.1["variance"], Value::Null);
    assert_eq!(unknown.1["complete"], false);
}

#[tokio::test]
async fn partial_and_full_card_payments_reduce_debt_without_new_spending() {
    let (client, _) = setup().await;
    let bank=client.create("accounts",json!({"name":"Bank","subtype":"bank","currency":"INR","opening_balance":{"amount":"1000.00","as_of":"2026-09-01T00:00:00+05:30"}})).await;
    let card=client.create("accounts",json!({"name":"Card","subtype":"credit_card","currency":"INR","opening_balance":{"amount":"0.00","as_of":"2026-09-01T00:00:00+05:30"}})).await;
    let category=client.category("Groceries","expense").await;
    client.transaction("expense","300.00",&card,&category,"personal").await;
    for (date,amount) in [("2026-10-05","100.00"),("2026-10-10","200.00")] {
        let payment=client.call("POST","transactions",json!({"event_type":"transfer","amount":amount,"currency":"INR","effective_date":date,"description":"Credit card payment","movements":[{"account_id":bank["id"],"amount":format!("-{amount}")},{"account_id":card["id"],"amount":amount}],"allocations":[]}),Some(&format!("card-payment-{date}")),None).await;
        assert_eq!(payment.0,StatusCode::CREATED,"{}",payment.1);
    }
    let september=client.call("GET","analytics/summary?from=2026-09-01&to=2026-10-01&currency=INR",json!({}),None,None).await.1;
    let october=client.call("GET","analytics/summary?from=2026-10-01&to=2026-11-01&currency=INR",json!({}),None,None).await.1;
    assert_eq!(september["net_spending"],"300.00");
    assert_eq!(october["net_spending"],"0.00");
    assert_eq!(october["transfer_volume"],"300.00");
    let card_now=client.call("GET",&format!("accounts/{}",card["id"].as_str().unwrap()),json!({}),None,None).await.1;
    let bank_now=client.call("GET",&format!("accounts/{}",bank["id"].as_str().unwrap()),json!({}),None,None).await.1;
    assert_eq!(card_now["balance"]["amount"],"0.00");
    assert_eq!(bank_now["balance"]["amount"],"700.00");
}

#[tokio::test]
async fn api_namespace_root_does_not_serve_the_spa() {
    let (client, _) = setup().await;
    for path in ["/api", "/api/", "/api/v1", "/api/v1/"] {
        let response = client
            .app
            .clone()
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        assert_eq!(
            response.headers()["content-type"],
            "application/json; charset=utf-8"
        );
    }
}

#[tokio::test]
async fn web_app_assets_support_home_screen_installation() {
    let (client, _) = setup().await;
    let get = |path| Request::builder().uri(path).body(Body::empty()).unwrap();
    let page = client.app.clone().oneshot(get("/")).await.unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let html = String::from_utf8(page.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(html.contains("apple-mobile-web-app-capable"));
    assert!(html.contains("/manifest.webmanifest"));
    assert!(html.contains("/apple-touch-icon.png"));
    assert!(html.contains("navigator.serviceWorker.register('/service-worker.js')"));
    let manifest = client.app.clone().oneshot(get("/manifest.webmanifest")).await.unwrap();
    assert_eq!(manifest.status(), StatusCode::OK);
    let body = manifest.into_body().collect().await.unwrap().to_bytes();
    let manifest: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(manifest["display"], "standalone");
    assert_eq!(manifest["start_url"], "/");
    assert_eq!(manifest["icons"][0]["sizes"], "192x192");
    assert_eq!(manifest["icons"][1]["sizes"], "512x512");
    for path in ["/service-worker.js", "/offline.html"] {
        let asset = client.app.clone().oneshot(get(path)).await.unwrap();
        assert_eq!(asset.status(), StatusCode::OK, "{path}");
    }
    for path in ["/apple-touch-icon.png", "/icon-192.png", "/icon-512.png"] {
        let icon = client.app.clone().oneshot(get(path)).await.unwrap();
        assert_eq!(icon.status(), StatusCode::OK, "{path}");
        let bytes = icon.into_body().collect().await.unwrap().to_bytes();
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "{path}");
    }
}

#[tokio::test]
async fn failed_login_attempts_are_persistently_throttled() {
    let (client, _) = setup().await;
    for _ in 0..10 {
        assert_eq!(
            client
                .call(
                    "POST",
                    "auth/login",
                    json!({"email":"owner@example.test","password":"incorrect-password"}),
                    None,
                    None
                )
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
    }
    let limited = client
        .call(
            "POST",
            "auth/login",
            json!({"email":"owner@example.test","password":"synthetic-password-123"}),
            None,
            None,
        )
        .await;
    assert_eq!(limited.0, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(limited.1["error"]["code"], "rate_limited");
}

async fn upload_file(
    client: &Client,
    manifest: Value,
    filename: &str,
    bytes: &[u8],
    key: &str,
) -> (StatusCode, Value) {
    let boundary = "finwise-synthetic-boundary";
    let mut data = Vec::new();
    data.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"manifest\"\r\nContent-Type: application/json\r\n\r\n{}\r\n",manifest).as_bytes());
    data.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"files[]\"; filename=\"{filename}\"\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes());
    data.extend_from_slice(bytes);
    data.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let request = Request::builder()
        .method("POST")
        .uri("/api/v1/imports")
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .header("cookie", &client.cookie)
        .header("x-csrf-token", &client.csrf)
        .header("idempotency-key", key)
        .body(Body::from(data))
        .unwrap();
    let response = client.app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}
async fn wait_for_file(client: &Client, batch: &str, file: &str) -> Value {
    for _ in 0..50 {
        let result = client
            .call(
                "GET",
                &format!("imports/{batch}/files/{file}"),
                json!({}),
                None,
                None,
            )
            .await;
        assert_eq!(result.0, StatusCode::OK, "{}", result.1);
        if !["uploaded", "parsing"].contains(&result.1["state"].as_str().unwrap_or("")) {
            return result.1;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("parse job did not finish")
}
#[tokio::test]
async fn xlsx_import_exact_money_multiplicity_pairing_and_repeat_upload() {
    let (client, pool) = setup().await;
    let bank = client.account("Bank", "bank").await;
    let cash = client.account("Cash", "cash").await;
    let food = client.category("Food", "expense").await;
    let salary = client.category("Salary", "income").await;
    let mapping = json!({"account_aliases":{"Bank":bank["id"],"Cash":cash["id"]},"category_mappings":[{"source_label":"Food","event_kind":"expense","category_id":food["id"]},{"source_label":"Salary","event_kind":"income","category_id":salary["id"]}]});
    let manifest = json!({"files":[{"source_kind":"money_manager","mapping":mapping}]});
    let fixture = include_bytes!("fixtures/money-manager-synthetic.xlsx");
    let (status, uploaded) = upload_file(
        &client,
        manifest.clone(),
        "month.xlsx",
        fixture,
        "month-upload",
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{uploaded}");
    let batch = uploaded["id"].as_str().unwrap();
    let file_id = uploaded["files"][0]["id"].as_str().unwrap();
    let file = wait_for_file(&client, batch, file_id).await;
    assert_eq!(file["row_count"], 5, "{file}");
    assert_eq!(file["state"], "needs_mapping");
    assert!(
        file["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "duplicate_accounts_header_last_column_ignored")
    );
    let preview = client
        .call(
            "GET",
            &format!("imports/{batch}/preview?file_id={file_id}"),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(preview.0, StatusCode::OK, "{}", preview.1);
    assert_eq!(preview.1["meta"]["unresolved_count"], 0, "{}", preview.1);
    assert_eq!(preview.1["data"][0]["amount"], "120.00");
    assert_eq!(preview.1["data"][0]["effective_date"], "2026-09-15");
    assert_eq!(
        preview.1["data"][2]["proposed_action"],
        "review_or_pair_transfer"
    );
    let batch_now = client
        .call("GET", &format!("imports/{batch}"), json!({}), None, None)
        .await
        .1;
    let revision = batch_now["revision"].as_i64().unwrap();
    let committed = client
        .call(
            "POST",
            &format!("imports/{batch}/commit"),
            json!({"expected_revision":revision}),
            Some("first-commit"),
            None,
        )
        .await;
    assert_eq!(committed.0, StatusCode::OK, "{}", committed.1);
    assert_eq!(committed.1["counts"]["created"], 3);
    assert_eq!(committed.1["counts"]["paired_transfers"], 1);
    assert_eq!(committed.1["outcomes"][0]["state"], "committed");
    let txs = client
        .call("GET", "transactions", json!({}), None, None)
        .await
        .1;
    assert_eq!(txs["data"].as_array().unwrap().len(), 4);
    let summary = client
        .call(
            "GET",
            "analytics/summary?from=2026-09-01&to=2026-10-01",
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(summary["income"], "500.00");
    assert_eq!(summary["net_spending"], "240.00");
    assert_eq!(summary["transfer_volume"], "100.00");
    let replay = client
        .call(
            "POST",
            &format!("imports/{batch}/commit"),
            json!({"expected_revision":revision}),
            Some("first-commit"),
            None,
        )
        .await;
    assert_eq!(replay.1, committed.1);
    // A correction must survive exact re-import without creating another transaction.
    let corrected=classify(&client,txs["data"].as_array().unwrap().iter().find(|v|v["event_type"]=="expense").unwrap(),json!({"transaction_type":"investment"})).await;
    let (status, second) =
        upload_file(&client, manifest, "month.xlsx", fixture, "second-upload").await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let batch2 = second["id"].as_str().unwrap();
    let file2 = second["files"][0]["id"].as_str().unwrap();
    wait_for_file(&client, batch2, file2).await;
    let preview = client
        .call(
            "GET",
            &format!("imports/{batch2}/preview?file_id={file2}"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(preview["meta"]["duplicate_candidate_count"], 5);
    let revision = client
        .call("GET", &format!("imports/{batch2}"), json!({}), None, None)
        .await
        .1["revision"]
        .as_i64()
        .unwrap();
    let repeat = client
        .call(
            "POST",
            &format!("imports/{batch2}/commit"),
            json!({"expected_revision":revision}),
            Some("repeat-commit"),
            None,
        )
        .await;
    assert_eq!(repeat.0, StatusCode::OK, "{}", repeat.1);
    assert_eq!(repeat.1["counts"]["created"], 0);
    assert_eq!(repeat.1["counts"]["paired_transfers"], 0);
    let preserved=client.call("GET",&format!("transactions/{}",corrected["id"].as_str().unwrap()),json!({}),None,None).await.1;
    assert_eq!(preserved["classification"],corrected["classification"]);
    assert_eq!(preserved["revision"],corrected["revision"]);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM resources WHERE kind='transactions'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 4);
    let manual = client
        .transaction("expense", "7.00", &bank, &food, "personal")
        .await;
    let yearly = client
        .call(
            "POST",
            "imports/money-manager/cleanup-preview",
            json!({"period":"2026"}),
            Some("year-cleanup-preview"),
            None,
        )
        .await;
    assert_eq!(yearly.0, StatusCode::OK, "{}", yearly.1);
    assert_eq!(yearly.1["count"], 4);
    let preview = client
        .call(
            "POST",
            "imports/money-manager/cleanup-preview",
            json!({"period":"2026-09"}),
            Some("month-cleanup-preview"),
            None,
        )
        .await;
    assert_eq!(preview.0, StatusCode::OK, "{}", preview.1);
    assert_eq!(preview.1["count"], 4);
    let reset = client
        .call(
            "POST",
            "imports/money-manager/cleanup",
            json!({"period":"2026-09","preview_token":preview.1["preview_token"]}),
            Some("month-cleanup-apply"),
            None,
        )
        .await;
    assert_eq!(reset.0, StatusCode::OK, "{}", reset.1);
    assert_eq!(reset.1["removed"], 4);
    let remaining = client
        .call("GET", "transactions", json!({}), None, None)
        .await
        .1;
    assert_eq!(remaining["data"].as_array().unwrap().len(), 1);
    assert_eq!(remaining["data"][0]["id"], manual["id"]);
    let (status,again)=upload_file(&client,json!({"files":[{"source_kind":"money_manager","mapping":{"account_aliases":{"Bank":bank["id"],"Cash":cash["id"]},"category_mappings":[{"source_label":"Food","event_kind":"expense","category_id":food["id"]},{"source_label":"Salary","event_kind":"income","category_id":salary["id"]}]}}]}),"month.xlsx",fixture,"after-cleanup-upload").await;
    assert_eq!(status, StatusCode::ACCEPTED, "{again}");
    let again_batch = again["id"].as_str().unwrap();
    wait_for_file(
        &client,
        again_batch,
        again["files"][0]["id"].as_str().unwrap(),
    )
    .await;
    let revision = client
        .call(
            "GET",
            &format!("imports/{again_batch}"),
            json!({}),
            None,
            None,
        )
        .await
        .1["revision"]
        .as_i64()
        .unwrap();
    let restored = client
        .call(
            "POST",
            &format!("imports/{again_batch}/commit"),
            json!({"expected_revision":revision}),
            Some("after-cleanup-commit"),
            None,
        )
        .await;
    assert_eq!(restored.0, StatusCode::OK, "{}", restored.1);
    assert_eq!(restored.1["counts"]["created"], 3);
    assert_eq!(restored.1["counts"]["paired_transfers"], 1);
    assert_eq!(
        client
            .call("GET", "transactions", json!({}), None, None)
            .await
            .1["data"]
            .as_array()
            .unwrap()
            .len(),
        5
    );
}

#[tokio::test]
#[ignore = "set FINWISE_TEST_DR_CR_WORKBOOK to a local statement XLS"]
async fn real_dr_cr_xls_imports_as_reconciliation_evidence() {
    let bytes = std::fs::read(std::env::var("FINWISE_TEST_DR_CR_WORKBOOK").unwrap()).unwrap();
    let (client, _) = setup().await;
    let bank = client.account("Statement bank", "bank").await;
    let (status, upload) = upload_file(&client, json!({"files":[{"source_kind":"bank_statement"}]}), "statement.xls", &bytes, "dr-cr-upload").await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let batch = upload["id"].as_str().unwrap();
    let file = upload["files"][0]["id"].as_str().unwrap();
    let parsed = wait_for_file(&client, batch, file).await;
    assert_eq!(parsed["state"], "needs_mapping");
    assert_eq!(parsed["row_count"], 9);
    let unmapped = client.call("GET", &format!("imports/{batch}/preview?file_id={file}"), json!({}), None, None).await;
    assert_eq!(unmapped.0, StatusCode::OK);
    let saved = client.call("PATCH", &format!("imports/{batch}/files/{file}/mapping"), json!({"mapping":{"account_id":bank["id"],"currency":"INR","date_locale":"DMY"}}), None, parsed["revision"].as_i64()).await;
    assert_eq!(saved.0, StatusCode::OK);
    let preview = client.call("GET", &format!("imports/{batch}/preview?file_id={file}"), json!({}), None, None).await;
    assert_eq!(preview.0, StatusCode::OK);
    assert_eq!(preview.1["meta"]["adapter"], "bank-dr-cr-xls-v1");
    assert_eq!(preview.1["meta"]["unresolved_count"], 0);
    let rows = preview.1["data"].as_array().unwrap();
    assert_eq!(rows[0]["effective_date"], "2026-11-02");
    assert!(rows.iter().any(|r| r["signed_movement"].as_str().unwrap_or("").starts_with('-')));
    assert!(rows.iter().any(|r| !r["signed_movement"].as_str().unwrap_or("").starts_with('-')));
    assert!(rows.iter().all(|r| r["statement_balance"].is_string()));
    let revision = client.call("GET", &format!("imports/{batch}"), json!({}), None, None).await.1["revision"].as_i64().unwrap();
    let committed = client.call("POST", &format!("imports/{batch}/commit"), json!({"expected_revision":revision}), Some("dr-cr-commit"), None).await;
    assert_eq!(committed.0, StatusCode::OK);
    assert_eq!(committed.1["counts"]["observations"], 9);
    let monthly = client.call("GET", &format!("accounts/{}/statement-months", bank["id"].as_str().unwrap()), json!({}), None, None).await;
    assert_eq!(monthly.0, StatusCode::OK);
    assert_eq!(monthly.1["data"].as_array().unwrap().len(), 2);
    let ledger = client.call("GET", &format!("accounts/{}/ledger", bank["id"].as_str().unwrap()), json!({}), None, None).await;
    assert!(ledger.1["data"].as_array().unwrap().iter().any(|r| r["event_type"] == "statement_balance"));
}

#[tokio::test]
#[ignore = "set FINWISE_TEST_ICICI_WORKBOOK to a local ICICI XLS"]
async fn real_icici_xls_imports_as_reconciliation_evidence() {
    let bytes = std::fs::read(std::env::var("FINWISE_TEST_ICICI_WORKBOOK").unwrap()).unwrap();
    let (client, _) = setup().await;
    let bank = client.account("ICICI", "bank").await;
    let manifest = json!({"files":[{"source_kind":"bank_statement"}]});
    let (status, upload) = upload_file(&client, manifest, "statement.xls", &bytes, "icici-upload").await;
    assert_eq!(status, StatusCode::ACCEPTED, "{upload}");
    let batch = upload["id"].as_str().unwrap();
    let file = upload["files"][0]["id"].as_str().unwrap();
    let parsed = wait_for_file(&client, batch, file).await;
    assert_eq!(parsed["state"], "needs_mapping", "{parsed}");
    let unmapped = client.call("GET", &format!("imports/{batch}/preview?file_id={file}&limit=200"), json!({}), None, None).await;
    assert_eq!(unmapped.0, StatusCode::OK, "{}", unmapped.1);
    assert_eq!(unmapped.1["meta"]["unresolved_count"], parsed["row_count"]);
    let saved = client.call("PATCH", &format!("imports/{batch}/files/{file}/mapping"), json!({"mapping":{"account_id":bank["id"],"currency":"INR","date_locale":"DMY"}}), None, parsed["revision"].as_i64()).await;
    assert_eq!(saved.0, StatusCode::OK, "{}", saved.1);
    let preview = client.call("GET", &format!("imports/{batch}/preview?file_id={file}&limit=200"), json!({}), None, None).await;
    assert_eq!(preview.0, StatusCode::OK, "{}", preview.1);
    assert_eq!(preview.1["meta"]["adapter"], "icici-bank-xls-v1");
    assert_eq!(preview.1["meta"]["unresolved_count"], 0, "{}", preview.1["meta"]);
    assert_eq!(preview.1["data"][0]["effective_date"], "2026-11-02");
    assert_eq!(preview.1["data"][0]["signed_movement"], "-20000.00");
    assert!(preview.1["data"].as_array().unwrap().iter().any(|r| r["signed_movement"] == "70000.00"));
    let revision = client.call("GET", &format!("imports/{batch}"), json!({}), None, None).await.1["revision"].as_i64().unwrap();
    let committed = client.call("POST", &format!("imports/{batch}/commit"), json!({"expected_revision":revision}), Some("icici-commit"), None).await;
    assert_eq!(committed.0, StatusCode::OK, "{}", committed.1);
    assert_eq!(committed.1["counts"]["observations"], parsed["row_count"]);
}

#[tokio::test]
#[ignore = "set FINWISE_TEST_BANK_WORKBOOK to a local account statement XLSX"]
async fn real_bank_statement_xlsx_imports_as_reconciliation_evidence() {
    let path = std::env::var("FINWISE_TEST_BANK_WORKBOOK").expect("FINWISE_TEST_BANK_WORKBOOK");
    let bytes = std::fs::read(path).unwrap();
    let (client, _) = setup().await;
    let bank = client.account("Statement bank", "bank").await;
    let manifest = json!({"files":[{"source_kind":"bank_statement","mapping":{"account_id":bank["id"],"currency":"INR","date_locale":"DMY"}}]});
    let (status, upload) = upload_file(
        &client,
        manifest,
        "statement.xlsx",
        &bytes,
        "statement-xlsx-upload",
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{upload}");
    let batch = upload["id"].as_str().unwrap();
    let file = upload["files"][0]["id"].as_str().unwrap();
    let parsed = wait_for_file(&client, batch, file).await;
    assert_eq!(parsed["row_count"], 27, "{parsed}");
    let preview = client
        .call(
            "GET",
            &format!("imports/{batch}/preview?file_id={file}"),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(preview.0, StatusCode::OK);
    assert_eq!(preview.1["meta"]["adapter"], "bank-statement-xlsx-v1");
    assert_eq!(preview.1["meta"]["unresolved_count"], 0);
    assert_eq!(preview.1["data"][0]["effective_date"], "2026-08-01");
    let revision = client
        .call("GET", &format!("imports/{batch}"), json!({}), None, None)
        .await
        .1["revision"]
        .as_i64()
        .unwrap();
    let committed = client
        .call(
            "POST",
            &format!("imports/{batch}/commit"),
            json!({"expected_revision":revision}),
            Some("statement-xlsx-commit"),
            None,
        )
        .await;
    assert_eq!(committed.0, StatusCode::OK, "{}", committed.1);
    assert_eq!(committed.1["counts"]["observations"], 27);
    let session = client
        .create(
            "reconciliation/sessions",
            json!({"account_id":bank["id"],"month":"2026-08"}),
        )
        .await;
    let items = client
        .call(
            "GET",
            &format!(
                "reconciliation/sessions/{}/items?side=statement&limit=200",
                session["id"].as_str().unwrap()
            ),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(items.0, StatusCode::OK, "{}", items.1);
    let observations = items.1["data"].as_array().unwrap();
    assert_eq!(observations.len(), 27);
    assert!(
        observations
            .iter()
            .all(|row| row["statement_balance"].is_string())
    );
    assert!(
        client
            .call("GET", "transactions", json!({}), None, None)
            .await
            .1["data"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn statement_balance_can_be_explicitly_recorded_as_a_dated_anchor() {
    let (client, _) = setup().await;
    let bank = client.create("accounts", json!({"name":"Bank","subtype":"bank","currency":"INR","opening_balance":{"amount":"1000.00","as_of":"2026-09-01T00:00:00+05:30"}})).await;
    let account = bank["id"].as_str().unwrap();
    let manifest = json!({"files":[{"source_kind":"bank_statement","mapping":{"account_id":account,"currency":"INR","date_locale":"DMY"}}]});
    let fixture = b"Date,Description,Debit,Credit,Balance\n2026-09-02,Test,100.00,,900.00\n2026-09-02,More,25.00,,875.00\n2026-09-03,Deposit,,40.00,915.00\n";
    let (_, upload) = upload_file(&client, manifest, "bank.csv", fixture, "anchor-upload").await;
    let batch = upload["id"].as_str().unwrap();
    let file = upload["files"][0]["id"].as_str().unwrap();
    wait_for_file(&client, batch, file).await;
    let revision = client.call("GET", &format!("imports/{batch}"), json!({}), None, None).await.1["revision"].as_i64().unwrap();
    let commit = client.call("POST", &format!("imports/{batch}/commit"), json!({"expected_revision":revision}), Some("anchor-commit"), None).await;
    assert_eq!(commit.0, StatusCode::OK, "{}", commit.1);
    let ledger = client.call("GET", &format!("accounts/{account}/ledger"), json!({}), None, None).await;
    let comparisons: Vec<_> = ledger.1["data"].as_array().unwrap().iter().filter(|row| row["event_type"] == "statement_balance").collect();
    assert_eq!(comparisons.len(), 2);
    assert!(comparisons.iter().any(|row| row["effective_date"] == "2026-09-02" && row["observed_amount"] == "875.00" && row["computed_from_start"] == "1000.00"));
    let mut cursor = None;
    let mut paginated = Vec::new();
    loop {
        let suffix = cursor.as_ref().map(|c| format!("&cursor={c}")).unwrap_or_default();
        let page = client.call("GET", &format!("accounts/{account}/ledger?limit=1{suffix}"), json!({}), None, None).await;
        assert_eq!(page.0, StatusCode::OK, "{}", page.1);
        paginated.extend(page.1["data"].as_array().unwrap().iter().cloned());
        cursor = page.1["page"]["next_cursor"].as_str().map(str::to_owned);
        if cursor.is_none() { break; }
    }
    assert_eq!(paginated.len(), ledger.1["data"].as_array().unwrap().len());
    assert!(paginated.iter().any(|row| row["event_type"] == "opening_balance"));
    let before = client.call("GET", &format!("accounts/{account}/balance-at?as_of=2026-09-03T23%3A59%3A59%2B05%3A30"), json!({}), None, None).await;
    assert_eq!(before.1["amount"], "1000.00");
    let path = format!("accounts/{account}/balance-checks");
    let input = json!({"statement_file_id":file,"statement_month":"2026-09","statement_date":"2026-09-02","confirm_end_of_day":true});
    let rejected = client.call("POST", &path, json!({"statement_file_id":file,"statement_month":"2026-09"}), Some("anchor-unconfirmed"), Some(1)).await;
    assert_eq!(rejected.0, StatusCode::BAD_REQUEST);
    let created = client.call("POST", &path, input.clone(), Some("anchor-create"), Some(1)).await;
    assert_eq!(created.0, StatusCode::CREATED, "{}", created.1);
    assert_eq!(created.1["amount"], "875.00");
    assert_eq!(created.1["variance"], "-125.00");
    assert_eq!(created.1["statement_file_id"], file);
    assert_eq!(created.1["statement_date"], "2026-09-02");
    let duplicate = client.call("POST", &path, input, Some("anchor-duplicate"), Some(2)).await;
    assert_eq!(duplicate.0, StatusCode::CONFLICT);
    let second = client.call("POST", &path, json!({"statement_file_id":file,"statement_month":"2026-09","statement_date":"2026-09-03","confirm_end_of_day":true}), Some("anchor-second-day"), Some(2)).await;
    assert_eq!(second.0, StatusCode::CREATED, "{}", second.1);
    assert_eq!(second.1["amount"], "915.00");
    let tx = client.call("GET", "transactions", json!({}), None, None).await;
    assert_eq!(tx.1["data"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn bank_csv_stays_evidence_only_and_download_is_scoped() {
    let (owner, _) = setup().await;
    let (partner, _) = partner(&owner).await;
    let bank = owner.account("Private bank", "bank").await;
    let manifest = json!({"files":[{"source_kind":"bank_statement","mapping":{"account_id":bank["id"],"currency":"INR"}}]});
    let fixture = include_bytes!("fixtures/bank-synthetic.csv");
    let (status, uploaded) =
        upload_file(&owner, manifest, "bank.csv", fixture, "bank-upload").await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let batch = uploaded["id"].as_str().unwrap();
    let file = uploaded["files"][0]["id"].as_str().unwrap();
    let parsed = wait_for_file(&owner, batch, file).await;
    assert_eq!(parsed["row_count"], 2, "{parsed}");
    let preview = owner
        .call(
            "GET",
            &format!("imports/{batch}/preview?file_id={file}"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(preview["meta"]["unresolved_count"], 0, "{preview}");
    assert_eq!(preview["data"][0]["signed_movement"], "-120.00");
    let revision = owner
        .call("GET", &format!("imports/{batch}"), json!({}), None, None)
        .await
        .1["revision"]
        .as_i64()
        .unwrap();
    let commit = owner
        .call(
            "POST",
            &format!("imports/{batch}/commit"),
            json!({"expected_revision":revision}),
            Some("bank-commit"),
            None,
        )
        .await;
    assert_eq!(commit.0, StatusCode::OK, "{}", commit.1);
    assert_eq!(commit.1["counts"]["observations"], 2);
    let monthly = owner
        .call(
            "GET",
            &format!(
                "accounts/{}/statements?month=2026-09",
                bank["id"].as_str().unwrap()
            ),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(monthly.0, StatusCode::OK, "{}", monthly.1);
    assert_eq!(monthly.1["statement_imports"].as_array().unwrap().len(), 1);
    assert_eq!(monthly.1["observation_unmatched_count"], 2);
    assert_eq!(monthly.1["provider_statement_available"], true);
    assert!(
        owner
            .call("GET", "transactions", json!({}), None, None)
            .await
            .1["data"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let path = format!("/api/v1/source-files/{file}/download");
    for (client, expected) in [(&owner, StatusCode::OK), (&partner, StatusCode::NOT_FOUND)] {
        let response = client
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(&path)
                    .header("cookie", &client.cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
        if expected == StatusCode::OK {
            assert_eq!(response.headers()["cache-control"], "no-store");
            assert_eq!(
                response
                    .into_body()
                    .collect()
                    .await
                    .unwrap()
                    .to_bytes()
                    .as_ref(),
                fixture
            );
        }
    }
}

#[tokio::test]
async fn multi_month_statement_reports_each_files_opening_and_closing() {
    let (client, _) = setup().await;
    let bank = client.account("Statement bank", "bank").await;
    let csv = b"Date,Debit,Credit,Description,Currency,Balance\n2026-07-31,100.00,,July purchase,INR,900.00\n2026-08-01,,200.00,August income,INR,1100.00\n2026-08-31,50.00,,August purchase,INR,1050.00\n";
    let (status, upload) = upload_file(&client, json!({"files":[{"source_kind":"bank_statement","mapping":{"account_id":bank["id"],"currency":"INR"}}]}), "two-months.csv", csv, "two-month-upload").await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let batch = upload["id"].as_str().unwrap();
    let file = upload["files"][0]["id"].as_str().unwrap();
    wait_for_file(&client, batch, file).await;
    let revision = client
        .call("GET", &format!("imports/{batch}"), json!({}), None, None)
        .await
        .1["revision"]
        .as_i64()
        .unwrap();
    let committed = client
        .call(
            "POST",
            &format!("imports/{batch}/commit"),
            json!({"expected_revision":revision}),
            Some("two-month-commit"),
            None,
        )
        .await;
    assert_eq!(committed.0, StatusCode::OK, "{}", committed.1);
    let (status, response, _) = client
        .call(
            "GET",
            &format!("accounts/{}/statement-months", bank["id"].as_str().unwrap()),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    let months = response["data"].as_array().unwrap();
    assert_eq!(months.len(), 2);
    assert_eq!(months[0]["month"], "2026-08");
    assert_eq!(months[0]["opening_balance"], "900.00");
    assert_eq!(months[0]["closing_balance"], "1050.00");
    assert_eq!(months[1]["month"], "2026-07");
    assert_eq!(months[1]["opening_balance"], "1000.00");
    assert_eq!(months[1]["closing_balance"], "900.00");
}

#[tokio::test]
async fn changed_reexport_requires_explicit_new_event_decision() {
    let (client, _) = setup().await;
    let bank = client.account("Bank", "bank").await;
    let cash = client.account("Cash", "cash").await;
    let food = client.category("Food", "expense").await;
    let salary = client.category("Salary", "income").await;
    let manifest = json!({"files":[{"source_kind":"money_manager","mapping":{"account_aliases":{"Bank":bank["id"],"Cash":cash["id"]},"category_mappings":[{"source_label":"Food","event_kind":"expense","category_id":food["id"]},{"source_label":"Salary","event_kind":"income","category_id":salary["id"]}]}}]});
    for (i, fixture) in [
        include_bytes!("fixtures/money-manager-synthetic.xlsx").as_slice(),
        include_bytes!("fixtures/money-manager-edited-note.xlsx").as_slice(),
    ]
    .into_iter()
    .enumerate()
    {
        let (_, upload) = upload_file(
            &client,
            manifest.clone(),
            "month.xlsx",
            fixture,
            &format!("edited-upload-{i}"),
        )
        .await;
        let batch = upload["id"].as_str().unwrap();
        let file = upload["files"][0]["id"].as_str().unwrap();
        wait_for_file(&client, batch, file).await;
        let preview = client
            .call(
                "GET",
                &format!("imports/{batch}/preview?file_id={file}"),
                json!({}),
                None,
                None,
            )
            .await
            .1;
        if i == 1 {
            assert_eq!(preview["meta"]["unresolved_count"], 2, "{preview}");
            assert_eq!(preview["data"][0]["issues"][0], "possible_existing_event");
        }
        let revision = client
            .call("GET", &format!("imports/{batch}"), json!({}), None, None)
            .await
            .1["revision"]
            .as_i64()
            .unwrap();
        let commit = client
            .call(
                "POST",
                &format!("imports/{batch}/commit"),
                json!({"expected_revision":revision}),
                Some(&format!("edited-commit-{i}")),
                None,
            )
            .await;
        assert_eq!(commit.0, StatusCode::OK, "{}", commit.1);
        if i == 1 {
            assert_eq!(commit.1["counts"]["created"], 0);
            assert_eq!(commit.1["counts"]["pending_review"], 2);
            assert_eq!(commit.1["outcomes"][0]["state"], "needs_review");
        }
    }
    let summary = client
        .call(
            "GET",
            "analytics/summary?from=2026-09-01&to=2026-10-01",
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(summary["net_spending"], "240.00");
}

#[tokio::test]
async fn saved_source_profile_mappings_resolve_unmapped_import() {
    let (client, _) = setup().await;
    let bank = client.account("Bank", "bank").await;
    let cash = client.account("Cash", "cash").await;
    let food = client.category("Food", "expense").await;
    let salary = client.category("Salary", "income").await;
    let (_, uploaded) = upload_file(
        &client,
        json!({"files":[{"source_kind":"money_manager"}]}),
        "month.xlsx",
        include_bytes!("fixtures/money-manager-synthetic.xlsx"),
        "profile-upload",
    )
    .await;
    let batch = uploaded["id"].as_str().unwrap();
    let file = uploaded["files"][0]["id"].as_str().unwrap();
    let parsed = wait_for_file(&client, batch, file).await;
    assert_eq!(parsed["state"], "needs_mapping");
    let profile = parsed["profile_id"].as_str().unwrap();
    for (label, account) in [("Bank", &bank), ("Cash", &cash)] {
        let id = uuid::Uuid::new_v4();
        let result = client
            .call(
                "PUT",
                &format!("source-profiles/{profile}/account-aliases/{id}"),
                json!({"source_label":label,"account_id":account["id"]}),
                None,
                None,
            )
            .await;
        assert_eq!(result.0, StatusCode::OK, "{}", result.1);
    }
    for (label, kind, category) in [("Food", "expense", &food), ("Salary", "income", &salary)] {
        let id = uuid::Uuid::new_v4();
        let result = client
            .call(
                "PUT",
                &format!("source-profiles/{profile}/category-mappings/{id}"),
                json!({"source_label":label,"event_kind":kind,"category_id":category["id"]}),
                None,
                None,
            )
            .await;
        assert_eq!(result.0, StatusCode::OK, "{}", result.1);
    }
    let preview = client
        .call(
            "GET",
            &format!("imports/{batch}/preview?file_id={file}"),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(preview.0, StatusCode::OK, "{}", preview.1);
    assert_eq!(preview.1["meta"]["unresolved_count"], 0, "{}", preview.1);
    let revision = client
        .call("GET", &format!("imports/{batch}"), json!({}), None, None)
        .await
        .1["revision"]
        .as_i64()
        .unwrap();
    let committed = client
        .call(
            "POST",
            &format!("imports/{batch}/commit"),
            json!({"expected_revision":revision}),
            Some("profile-commit"),
            None,
        )
        .await;
    assert_eq!(committed.0, StatusCode::OK, "{}", committed.1);
    assert_eq!(committed.1["counts"]["created"], 3);
    assert_eq!(committed.1["counts"]["paired_transfers"], 1);
}

async fn bank_evidence(client: &Client, bank: &Value) {
    let key = uuid::Uuid::new_v4().to_string();
    let (status,upload)=upload_file(client,json!({"files":[{"source_kind":"bank_statement","mapping":{"account_id":bank["id"],"currency":"INR"}}]}),"bank.csv",include_bytes!("fixtures/bank-synthetic.csv"),&key).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{upload}");
    let batch = upload["id"].as_str().unwrap();
    wait_for_file(client, batch, upload["files"][0]["id"].as_str().unwrap()).await;
    let revision = client
        .call("GET", &format!("imports/{batch}"), json!({}), None, None)
        .await
        .1["revision"]
        .as_i64()
        .unwrap();
    let result = client
        .call(
            "POST",
            &format!("imports/{batch}/commit"),
            json!({}),
            Some(&format!("commit-{key}")),
            Some(revision),
        )
        .await;
    assert_eq!(result.0, StatusCode::OK, "{}", result.1);
}

#[tokio::test]
async fn automatic_matching_marks_only_unique_exact_pairs_without_changing_balance() {
    let (client, _) = setup().await;
    let bank = client
        .create("accounts", json!({"name":"Bank","subtype":"bank","currency":"INR","opening_balance":{"amount":"1000.00","as_of":"2026-09-01T00:00:00+05:30"}}))
        .await;
    let food = client.category("Food", "expense").await;
    let tx = client
        .transaction("expense", "120.00", &bank, &food, "personal")
        .await;
    let salary = client.category("Salary", "income").await;
    let mut income = transaction("income", "500.00", &bank, &salary, "personal");
    income["effective_date"] = json!("2026-09-16");
    let income = client.create("transactions", income).await;
    bank_evidence(&client, &bank).await;
    let session = client
        .create(
            "reconciliation/sessions",
            json!({"account_id":bank["id"],"month":"2026-09"}),
        )
        .await;
    let root = format!(
        "reconciliation/sessions/{}",
        session["id"].as_str().unwrap()
    );
    let before = client
        .call(
            "GET",
            &format!(
                "accounts/{}/balance-at?as_of=2026-09-30T23%3A59%3A00%2B05%3A30",
                bank["id"].as_str().unwrap()
            ),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    let matched = client
        .call(
            "POST",
            &format!("{root}/auto-match"),
            json!({}),
            Some("auto-exact"),
            Some(1),
        )
        .await;
    assert_eq!(matched.0, StatusCode::OK, "{}", matched.1);
    assert_eq!(matched.1["matched_count"], 2);
    let ledger = client
        .call(
            "GET",
            &format!("{root}/items?side=ledger"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(ledger["data"][0]["id"], tx["id"]);
    assert_eq!(ledger["data"][0]["state"], "matched");
    assert_eq!(ledger["data"][1]["id"], income["id"]);
    assert_eq!(ledger["data"][1]["state"], "matched");
    let observations = client
        .call(
            "GET",
            &format!("{root}/items?side=statement"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(
        observations["data"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|v| v["state"] == "unmatched")
            .count(),
        0
    );
    let after = client
        .call(
            "GET",
            &format!(
                "accounts/{}/balance-at?as_of=2026-09-30T23%3A59%3A00%2B05%3A30",
                bank["id"].as_str().unwrap()
            ),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(before["amount"], "1380.00");
    assert_eq!(before["amount"], after["amount"]);
}

#[tokio::test]
async fn automatic_matching_leaves_ambiguous_pairs_for_review() {
    let (client, _) = setup().await;
    let bank = client.account("Bank", "bank").await;
    let food = client.category("Food", "expense").await;
    client
        .transaction("expense", "120.00", &bank, &food, "personal")
        .await;
    client
        .transaction("expense", "120.00", &bank, &food, "personal")
        .await;
    bank_evidence(&client, &bank).await;
    let session = client
        .create(
            "reconciliation/sessions",
            json!({"account_id":bank["id"],"month":"2026-09"}),
        )
        .await;
    let root = format!(
        "reconciliation/sessions/{}",
        session["id"].as_str().unwrap()
    );
    let result = client
        .call(
            "POST",
            &format!("{root}/auto-match"),
            json!({}),
            Some("auto-ambiguous"),
            Some(1),
        )
        .await;
    assert_eq!(result.0, StatusCode::OK, "{}", result.1);
    assert_eq!(result.1["matched_count"], 0);
    assert_eq!(result.1["session_revision"], 1);
}

#[tokio::test]
async fn grouped_match_attaches_multiple_rows_on_both_sides() {
    let (client, _) = setup().await;
    let bank = client.account("Bank", "bank").await;
    let food = client.category("Food", "expense").await;
    let eighty = client
        .transaction("expense", "80.00", &bank, &food, "personal")
        .await;
    let forty = client
        .transaction("expense", "40.00", &bank, &food, "personal")
        .await;
    let csv=b"Date,Debit,Credit,Description,Currency\n2026-09-15,70.00,,First debit,INR\n2026-09-15,50.00,,Second debit,INR\n";
    let key = uuid::Uuid::new_v4().to_string();
    let (status,upload)=upload_file(&client,json!({"files":[{"source_kind":"bank_statement","mapping":{"account_id":bank["id"],"currency":"INR"}}]}),"grouped.csv",csv,&key).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{upload}");
    let batch = upload["id"].as_str().unwrap();
    wait_for_file(&client, batch, upload["files"][0]["id"].as_str().unwrap()).await;
    let revision = client
        .call("GET", &format!("imports/{batch}"), json!({}), None, None)
        .await
        .1["revision"]
        .as_i64()
        .unwrap();
    let committed = client
        .call(
            "POST",
            &format!("imports/{batch}/commit"),
            json!({}),
            Some("grouped-commit"),
            Some(revision),
        )
        .await;
    assert_eq!(committed.0, StatusCode::OK, "{}", committed.1);
    let session = client
        .create(
            "reconciliation/sessions",
            json!({"account_id":bank["id"],"month":"2026-09"}),
        )
        .await;
    let root = format!(
        "reconciliation/sessions/{}",
        session["id"].as_str().unwrap()
    );
    let observations = client
        .call(
            "GET",
            &format!("{root}/items?side=statement"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    let rows = observations["data"].as_array().unwrap();
    let seventy = rows.iter().find(|v| v["amount"] == "-70.00").unwrap();
    let fifty = rows.iter().find(|v| v["amount"] == "-50.00").unwrap();
    let allocations = json!([
        {"ledger_id":eighty["id"],"ledger_revision":1,"observation_id":seventy["id"],"amount":"-70.00"},
        {"ledger_id":eighty["id"],"ledger_revision":1,"observation_id":fifty["id"],"amount":"-10.00"},
        {"ledger_id":forty["id"],"ledger_revision":1,"observation_id":fifty["id"],"amount":"-40.00"}
    ]);
    let matched = client
        .call(
            "POST",
            &format!("{root}/matches"),
            json!({"decision":"accept","allocations":allocations}),
            Some("grouped-match"),
            Some(1),
        )
        .await;
    assert_eq!(matched.0, StatusCode::OK, "{}", matched.1);
    let ledger = client
        .call(
            "GET",
            &format!("{root}/items?side=ledger"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert!(
        ledger["data"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["state"] == "matched")
    );
    let first = client
        .call(
            "GET",
            &format!("transactions/{}", eighty["id"].as_str().unwrap()),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(
        first["reconciliation_evidence"].as_array().unwrap().len(),
        2
    );
    assert_eq!(first["reconciliation_state"], "matched");
}

#[tokio::test]
async fn reconciliation_amendment_updates_ledger_and_preserves_original_for_export() {
    let (client, _) = setup().await;
    let bank = client.create("accounts", json!({"name":"Bank","subtype":"bank","currency":"INR","opening_balance":{"amount":"1000.00","as_of":"2026-09-01T00:00:00+05:30"}})).await;
    let food = client.category("Food", "expense").await;
    let travel = client.category("Travel", "expense").await;
    let tx = client.create("transactions",json!({"event_type":"expense","amount":"100.00","currency":"INR","effective_date":"2026-09-15","description":"Split expense","movements":[{"account_id":bank["id"],"amount":"-100.00"}],"allocations":[{"category_id":food["id"],"amount":"60.00","scope":"personal"},{"category_id":travel["id"],"amount":"40.00","scope":"personal"}]})).await;
    bank_evidence(&client, &bank).await;
    let session = client
        .create(
            "reconciliation/sessions",
            json!({"account_id":bank["id"],"month":"2026-09"}),
        )
        .await;
    let root = format!(
        "reconciliation/sessions/{}",
        session["id"].as_str().unwrap()
    );
    let observations = client
        .call(
            "GET",
            &format!("{root}/items?side=statement"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    let observation = observations["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["amount"] == "-120.00")
        .unwrap();
    let body = json!({"ledger_id":tx["id"],"ledger_revision":tx["revision"],"observation_id":observation["id"],"proposed_amount":"-120.00","reason":"Statement shows a different amount"});
    let saved = client
        .call(
            "POST",
            &format!("{root}/amendments"),
            body.clone(),
            Some("amendment"),
            Some(1),
        )
        .await;
    assert_eq!(saved.0, StatusCode::OK, "{}", saved.1);
    assert_eq!(saved.1["original_movement"], "-100.00");
    assert_eq!(saved.1["proposed_movement"], "-120.00");
    assert_eq!(saved.1["difference"], "-20.00");
    let original = client
        .call(
            "GET",
            &format!("transactions/{}", tx["id"].as_str().unwrap()),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(original["amount"], "120.00");
    assert_eq!(original["revision"], 2);
    assert_eq!(original["allocations"][0]["amount"], "72.00");
    assert_eq!(original["allocations"][1]["amount"], "48.00");
    assert_eq!(original["amendment"]["original_amount"], "100.00");
    assert_eq!(original["amendment"]["id"], saved.1["id"]);
    let summary = client
        .call(
            "GET",
            "analytics/summary?from=2026-09-01&to=2026-10-01",
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(summary["net_spending"], "120.00");
    let categories = client
        .call(
            "GET",
            "analytics/categories?scope=personal&from=2026-09-01&to=2026-10-01&currency=INR",
            json!({}),
            None,
            None,
        )
        .await
        .1;
    let category_rows = categories["data"].as_array().unwrap();
    assert_eq!(
        category_rows
            .iter()
            .find(|v| v["id"] == food["id"])
            .unwrap()["amount"],
        "72.00"
    );
    assert_eq!(
        category_rows
            .iter()
            .find(|v| v["id"] == travel["id"])
            .unwrap()["amount"],
        "48.00"
    );
    let balance = client
        .call(
            "GET",
            &format!(
                "accounts/{}/balance-at?as_of=2026-09-30T23%3A59%3A00%2B05%3A30",
                bank["id"].as_str().unwrap()
            ),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(balance["amount"], "880.00");
    let listed = client
        .call("GET", &format!("{root}/amendments"), json!({}), None, None)
        .await
        .1;
    assert_eq!(listed["data"][0]["id"], saved.1["id"]);
    assert_eq!(listed["data"][0]["stale"], false);
    let current_session = client.call("GET", &root, json!({}), None, None).await.1;
    let session_revision = current_session["revision"].as_i64().unwrap();
    let duplicate = client
        .call(
            "POST",
            &format!("{root}/amendments"),
            body.clone(),
            Some("duplicate-amendment"),
            Some(session_revision),
        )
        .await;
    assert_eq!(duplicate.0, StatusCode::CONFLICT);
    let cancelled = client
        .call(
            "POST",
            &format!(
                "{root}/amendments/{}/cancel",
                saved.1["id"].as_str().unwrap()
            ),
            json!({"amendment_revision":1,"reason":"Wrong pair selected"}),
            Some("cancel-amendment"),
            Some(session_revision),
        )
        .await;
    assert_eq!(cancelled.0, StatusCode::CONFLICT);
}

#[tokio::test]
async fn grouped_difference_can_amend_one_transaction_after_partial_attachment() {
    let (client, _) = setup().await;
    let bank = client.account("Bank", "bank").await;
    let food = client.category("Food", "expense").await;
    let first = client
        .transaction("expense", "80.00", &bank, &food, "personal")
        .await;
    let second = client
        .transaction("expense", "40.00", &bank, &food, "personal")
        .await;
    let csv = b"Date,Debit,Credit,Description,Currency\n2026-09-15,121.00,,Combined debit,INR\n";
    let key = uuid::Uuid::new_v4().to_string();
    let (status, upload) = upload_file(&client, json!({"files":[{"source_kind":"bank_statement","mapping":{"account_id":bank["id"],"currency":"INR"}}]}), "group-difference.csv", csv, &key).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{upload}");
    let batch = upload["id"].as_str().unwrap();
    wait_for_file(&client, batch, upload["files"][0]["id"].as_str().unwrap()).await;
    let revision = client
        .call("GET", &format!("imports/{batch}"), json!({}), None, None)
        .await
        .1["revision"]
        .as_i64()
        .unwrap();
    let committed = client
        .call(
            "POST",
            &format!("imports/{batch}/commit"),
            json!({}),
            Some("group-difference-commit"),
            Some(revision),
        )
        .await;
    assert_eq!(committed.0, StatusCode::OK, "{}", committed.1);
    let session = client
        .create(
            "reconciliation/sessions",
            json!({"account_id":bank["id"],"month":"2026-09"}),
        )
        .await;
    let root = format!(
        "reconciliation/sessions/{}",
        session["id"].as_str().unwrap()
    );
    let statement = client
        .call(
            "GET",
            &format!("{root}/items?side=statement"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    let observation = &statement["data"][0];
    let matched = client.call("POST", &format!("{root}/matches"), json!({"decision":"accept","allocations":[
        {"ledger_id":first["id"],"ledger_revision":1,"observation_id":observation["id"],"amount":"-80.00"},
        {"ledger_id":second["id"],"ledger_revision":1,"observation_id":observation["id"],"amount":"-40.00"}
    ]}), Some("group-difference-match"), Some(1)).await;
    assert_eq!(matched.0, StatusCode::OK, "{}", matched.1);
    let before = client
        .call(
            "GET",
            &format!("{root}/items?side=statement"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(before["data"][0]["remaining"], "-1.00");
    let current = client.call("GET", &root, json!({}), None, None).await.1;
    let failed = client.call("POST", &format!("{root}/amendments/batch"), json!({"amendments":[
        {"ledger_id":first["id"],"ledger_revision":1,"observation_id":observation["id"],"proposed_amount":"-81.00","proposed_date":"2026-09-15","reason":"One rupee missing"},
        {"ledger_id":second["id"],"ledger_revision":1,"observation_id":observation["id"],"proposed_amount":"40.00","proposed_date":"2026-09-15","reason":"Invalid direction"}
    ]}), Some("group-difference-invalid-batch"), current["revision"].as_i64()).await;
    assert_eq!(failed.0, StatusCode::BAD_REQUEST, "{}", failed.1);
    let unchanged = client
        .call(
            "GET",
            &format!("{root}/items?side=ledger"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(
        unchanged["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["id"] == first["id"])
            .unwrap()["amount"],
        "-80.00"
    );
    let amendment = client.call("POST", &format!("{root}/amendments/batch"), json!({"amendments":[{"ledger_id":first["id"],"ledger_revision":1,"observation_id":observation["id"],"proposed_amount":"-81.00","proposed_date":"2026-09-15","reason":"One rupee missing from the first transaction"}]}), Some("group-difference-amendment"), current["revision"].as_i64()).await;
    assert_eq!(amendment.0, StatusCode::OK, "{}", amendment.1);
    let ledger = client
        .call(
            "GET",
            &format!("{root}/items?side=ledger"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    let first_after = ledger["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == first["id"])
        .unwrap();
    let second_after = ledger["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == second["id"])
        .unwrap();
    assert_eq!(first_after["remaining"], "-81.00");
    assert_eq!(second_after["remaining"], "-40.00");
    let statement_after = client
        .call(
            "GET",
            &format!("{root}/items?side=statement"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(statement_after["data"][0]["remaining"], "-121.00");
    let current = client.call("GET", &root, json!({}), None, None).await.1;
    let finished = client.call("POST", &format!("{root}/matches"), json!({"decision":"accept","allocations":[
        {"ledger_id":first["id"],"ledger_revision":first_after["revision"],"observation_id":observation["id"],"amount":"-81.00"},
        {"ledger_id":second["id"],"ledger_revision":second_after["revision"],"observation_id":observation["id"],"amount":"-40.00"}
    ]}), Some("group-difference-finish"), current["revision"].as_i64()).await;
    assert_eq!(finished.0, StatusCode::OK, "{}", finished.1);
    let final_statement = client
        .call(
            "GET",
            &format!("{root}/items?side=statement"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(final_statement["data"][0]["state"], "matched");
}

#[tokio::test]
async fn reconciliation_ignores_and_grouped_statement_creation_are_auditable() {
    let (client, _) = setup().await;
    let bank = client.account("Bank", "bank").await;
    let food = client.category("Food", "expense").await;
    let existing = client
        .transaction("expense", "10.00", &bank, &food, "personal")
        .await;
    let csv=b"Date,Debit,Credit,Description,Currency\n2026-09-15,70.00,,First debit,INR\n2026-09-16,50.00,,Second debit,INR\n";
    let key = uuid::Uuid::new_v4().to_string();
    let (status,upload)=upload_file(&client,json!({"files":[{"source_kind":"bank_statement","mapping":{"account_id":bank["id"],"currency":"INR"}}]}),"create-group.csv",csv,&key).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{upload}");
    let batch = upload["id"].as_str().unwrap();
    wait_for_file(&client, batch, upload["files"][0]["id"].as_str().unwrap()).await;
    let rev = client
        .call("GET", &format!("imports/{batch}"), json!({}), None, None)
        .await
        .1["revision"]
        .as_i64()
        .unwrap();
    assert_eq!(
        client
            .call(
                "POST",
                &format!("imports/{batch}/commit"),
                json!({}),
                Some("create-group-commit"),
                Some(rev)
            )
            .await
            .0,
        StatusCode::OK
    );
    let session = client
        .create(
            "reconciliation/sessions",
            json!({"account_id":bank["id"],"month":"2026-09"}),
        )
        .await;
    let root = format!(
        "reconciliation/sessions/{}",
        session["id"].as_str().unwrap()
    );
    let statements = client
        .call(
            "GET",
            &format!("{root}/items?side=statement"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    let ids: Vec<Value> = statements["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].clone())
        .collect();
    let ignored=client.call("POST",&format!("{root}/ignored"),json!({"ledger_ids":[existing["id"]],"observation_ids":[ids[0]],"reason":"Review separately"}),Some("ignore-both"),Some(1)).await;
    assert_eq!(ignored.0, StatusCode::OK, "{}", ignored.1);
    let ledger = client
        .call(
            "GET",
            &format!("{root}/items?side=ledger"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(ledger["data"][0]["state"], "ignored");
    let current = client.call("GET", &root, json!({}), None, None).await.1;
    assert_eq!(current["current"]["ledger_unmatched_count"], 0);
    assert_eq!(current["current"]["observation_unmatched_count"], 1);
    let create_body = json!({"observation_ids":ids,"description":"Grouped card spending","effective_date":"2026-09-16","category_id":food["id"],"scope":"personal","reason":"Missing from Money Manager"});
    let rejected = client
        .call(
            "POST",
            &format!("{root}/created-ledger-entries"),
            create_body.clone(),
            Some("create-ignored"),
            current["revision"].as_i64(),
        )
        .await;
    assert_eq!(rejected.0, StatusCode::CONFLICT);
    for ignored_row in ignored.1["ignored"].as_array().unwrap() {
        let current = client.call("GET", &root, json!({}), None, None).await.1;
        let restored = client
            .call(
                "POST",
                &format!(
                    "{root}/ignored/{}/restore",
                    ignored_row["id"].as_str().unwrap()
                ),
                json!({"ignore_revision":ignored_row["revision"]}),
                Some(&format!("restore-{}", ignored_row["id"].as_str().unwrap())),
                current["revision"].as_i64(),
            )
            .await;
        assert_eq!(restored.0, StatusCode::OK, "{}", restored.1);
    }
    let current = client.call("GET", &root, json!({}), None, None).await.1;
    let created = client
        .call(
            "POST",
            &format!("{root}/created-ledger-entries"),
            create_body,
            Some("create-grouped-entry"),
            current["revision"].as_i64(),
        )
        .await;
    assert_eq!(created.0, StatusCode::OK, "{}", created.1);
    assert_eq!(created.1["transaction"]["amount"], "120.00");
    assert_eq!(
        created.1["transaction"]["reconciliation_created"]["status"],
        "pending_money_manager_update"
    );
    assert_eq!(
        created.1["transaction"]["source_refs"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let listed = client
        .call(
            "GET",
            &format!("{root}/created-ledger-entries"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(listed["data"].as_array().unwrap().len(), 1);
    let refreshed = client
        .call(
            "GET",
            &format!("{root}/items?side=statement"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert!(
        refreshed["data"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["state"] == "matched")
    );
    let detail = client
        .call(
            "GET",
            &format!(
                "transactions/{}",
                created.1["transaction"]["id"].as_str().unwrap()
            ),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(
        detail["reconciliation_evidence"].as_array().unwrap().len(),
        2
    );
    let summary = client
        .call(
            "GET",
            "analytics/summary?from=2026-09-01&to=2026-10-01",
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(summary["net_spending"], "130.00");
}

#[tokio::test]
async fn internal_transfer_connects_both_accounts_and_statement_reviews() {
    let (client, _) = setup().await;
    let source = client.account("Source bank", "bank").await;
    let destination = client.account("Destination bank", "bank").await;
    let food = client.category("Food", "expense").await;
    let existing = client
        .transaction("expense", "30.00", &source, &food, "personal")
        .await;
    let statements:[(&Value,&str,&[u8]);2]=[
        (&source,"source-transfer.csv",b"Date,Debit,Credit,Description,Currency\n2026-09-15,75.00,,Transfer out,INR\n2026-09-15,30.00,,Second transfer out,INR\n2026-09-15,20.00,,Automatically matched transfer out,INR\n"),
        (&destination,"destination-transfer.csv",b"Date,Debit,Credit,Description,Currency\n2026-09-15,,75.00,Transfer in,INR\n2026-09-15,,30.00,Second transfer in,INR\n2026-09-15,,20.00,Automatically matched transfer in,INR\n"),
    ];
    for (account, name, csv) in statements {
        let key = uuid::Uuid::new_v4().to_string();
        let (status,upload)=upload_file(&client,json!({"files":[{"source_kind":"bank_statement","mapping":{"account_id":account["id"],"currency":"INR"}}]}),name,csv,&key).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{upload}");
        let batch = upload["id"].as_str().unwrap();
        wait_for_file(&client, batch, upload["files"][0]["id"].as_str().unwrap()).await;
        let revision = client
            .call("GET", &format!("imports/{batch}"), json!({}), None, None)
            .await
            .1["revision"]
            .as_i64()
            .unwrap();
        let committed = client
            .call(
                "POST",
                &format!("imports/{batch}/commit"),
                json!({}),
                Some(&format!("commit-{key}")),
                Some(revision),
            )
            .await;
        assert_eq!(committed.0, StatusCode::OK, "{}", committed.1);
    }
    let review = client
        .create(
            "reconciliation/sessions",
            json!({"account_id":source["id"],"month":"2026-09"}),
        )
        .await;
    let root = format!("reconciliation/sessions/{}", review["id"].as_str().unwrap());
    let source_rows = client
        .call(
            "GET",
            &format!("{root}/items?side=statement"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    let outgoing = source_rows["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["amount"] == "-75.00")
        .unwrap();
    let candidate = client
        .call(
            "GET",
            &format!(
                "{root}/internal-transfer-candidates?observation_id={}",
                outgoing["id"].as_str().unwrap()
            ),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(candidate.0, StatusCode::OK, "{}", candidate.1);
    assert_eq!(candidate.1["data"].as_array().unwrap().len(), 1);
    let incoming = &candidate.1["data"][0];
    assert_eq!(incoming["account_id"], destination["id"]);
    let created=client.call("POST",&format!("{root}/internal-transfer"),json!({"observation_id":outgoing["id"],"counterpart_account_id":destination["id"],"counterpart_observation_id":incoming["observation_id"],"description":"Move between banks","reason":"Own-account transfer"}),Some("create-internal-transfer"),Some(1)).await;
    assert_eq!(created.0, StatusCode::OK, "{}", created.1);
    assert_eq!(created.1["transaction"]["event_type"], "transfer");
    assert_eq!(
        created.1["transaction"]["reconciliation_created"]["action"],
        "add_transfer"
    );
    assert_eq!(
        created.1["transaction"]["movements"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(created.1["source_match"].is_object());
    assert!(created.1["counterpart_match"].is_object());
    let destination_root = format!(
        "reconciliation/sessions/{}",
        created.1["counterpart_session_id"].as_str().unwrap()
    );
    let dest_rows = client
        .call(
            "GET",
            &format!("{destination_root}/items?side=statement"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(
        dest_rows["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["amount"] == "75.00")
            .unwrap()["state"],
        "matched"
    );
    let remaining = source_rows["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["amount"] == "-30.00")
        .unwrap();
    let candidate = client
        .call(
            "GET",
            &format!(
                "{root}/internal-transfer-candidates?ledger_id={}",
                existing["id"].as_str().unwrap()
            ),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    let incoming_second = &candidate["data"][0];
    let current = client.call("GET", &root, json!({}), None, None).await.1;
    let converted=client.call("POST",&format!("{root}/internal-transfer"),json!({"ledger_id":existing["id"],"observation_id":remaining["id"],"counterpart_account_id":destination["id"],"counterpart_observation_id":incoming_second["observation_id"],"reason":"This expense was a transfer"}),Some("convert-internal-transfer"),current["revision"].as_i64()).await;
    assert_eq!(converted.0, StatusCode::OK, "{}", converted.1);
    assert_eq!(converted.1["transaction"]["id"], existing["id"]);
    assert_eq!(converted.1["transaction"]["event_type"], "transfer");
    assert_eq!(
        converted.1["transaction"]["allocations"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        converted.1["transaction"]["reconciliation_created"]["action"],
        "update_transfer"
    );
    let detail = client
        .call(
            "GET",
            &format!("transactions/{}", existing["id"].as_str().unwrap()),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(detail["reconciliation_state"], "matched");
    assert_eq!(
        detail["reconciliation_evidence"].as_array().unwrap().len(),
        2
    );
    let changes = client
        .call(
            "GET",
            &format!("{root}/created-ledger-entries"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(changes["data"].as_array().unwrap().len(), 2);
    let auto_expense = client
        .transaction("expense", "20.00", &source, &food, "personal")
        .await;
    let current = client.call("GET", &root, json!({}), None, None).await.1;
    let automatic = client
        .call(
            "POST",
            &format!("{root}/auto-match"),
            json!({}),
            Some("auto-match-transfer"),
            current["revision"].as_i64(),
        )
        .await;
    assert_eq!(automatic.0, StatusCode::OK, "{}", automatic.1);
    assert_eq!(automatic.1["matched_count"], 1);
    let matched_candidate = client
        .call(
            "GET",
            &format!(
                "{root}/internal-transfer-candidates?ledger_id={}",
                auto_expense["id"].as_str().unwrap()
            ),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(
        matched_candidate.0,
        StatusCode::OK,
        "{}",
        matched_candidate.1
    );
    assert_eq!(matched_candidate.1["data"].as_array().unwrap().len(), 1);
    let current = client.call("GET", &root, json!({}), None, None).await.1;
    let reclassified = client.call("POST", &format!("{root}/internal-transfer"),json!({"ledger_id":auto_expense["id"],"counterpart_account_id":destination["id"],"counterpart_observation_id":matched_candidate.1["data"][0]["observation_id"],"reason":"Automatic match was an internal transfer"}),Some("convert-auto-matched-transfer"),current["revision"].as_i64()).await;
    assert_eq!(reclassified.0, StatusCode::OK, "{}", reclassified.1);
    assert_eq!(reclassified.1["transaction"]["event_type"], "transfer");
    assert!(reclassified.1["source_match"].is_object());
    assert!(reclassified.1["counterpart_match"].is_object());
    let summary = client
        .call(
            "GET",
            "analytics/summary?from=2026-09-01&to=2026-10-01",
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(summary["net_spending"], "0.00");
    assert_eq!(summary["transfer_volume"], "125.00");
}

#[tokio::test]
async fn date_only_amendment_moves_transaction_to_statement_date() {
    let (client, _) = setup().await;
    let bank = client.account("Bank", "bank").await;
    let salary = client.category("Salary", "income").await;
    let tx = client
        .transaction("income", "500.00", &bank, &salary, "personal")
        .await;
    bank_evidence(&client, &bank).await;
    let session = client
        .create(
            "reconciliation/sessions",
            json!({"account_id":bank["id"],"month":"2026-09"}),
        )
        .await;
    let root = format!(
        "reconciliation/sessions/{}",
        session["id"].as_str().unwrap()
    );
    let observations = client
        .call(
            "GET",
            &format!("{root}/items?side=statement"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    let observation = observations["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["amount"] == "500.00")
        .unwrap();
    let saved = client.call("POST", &format!("{root}/amendments"), json!({"ledger_id":tx["id"],"ledger_revision":1,"observation_id":observation["id"],"proposed_amount":"500.00","reason":"Posting date differs"}), Some("date-amendment"), Some(1)).await;
    assert_eq!(saved.0, StatusCode::OK, "{}", saved.1);
    assert_eq!(saved.1["difference"], "0.00");
    assert_eq!(saved.1["original_date"], "2026-09-15");
    assert_eq!(saved.1["proposed_date"], "2026-09-16");
    let original = client
        .call(
            "GET",
            &format!("transactions/{}", tx["id"].as_str().unwrap()),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(original["amount"], "500.00");
    assert_eq!(original["effective_date"], "2026-09-16");
    assert_eq!(original["amendment"]["original_date"], "2026-09-15");
}

#[tokio::test]
async fn transfer_amendment_updates_both_account_movements_without_spending() {
    let (client, _) = setup().await;
    let bank=client.create("accounts",json!({"name":"Bank","subtype":"bank","currency":"INR","opening_balance":{"amount":"1000.00","as_of":"2026-09-01T00:00:00+05:30"}})).await;
    let cash=client.create("accounts",json!({"name":"Cash","subtype":"cash","currency":"INR","opening_balance":{"amount":"0.00","as_of":"2026-09-01T00:00:00+05:30"}})).await;
    let tx=client.create("transactions",json!({"event_type":"transfer","amount":"100.00","currency":"INR","effective_date":"2026-09-15","description":"Cash withdrawal","movements":[{"account_id":bank["id"],"amount":"-100.00"},{"account_id":cash["id"],"amount":"100.00"}],"allocations":[]})).await;
    bank_evidence(&client, &bank).await;
    let session = client
        .create(
            "reconciliation/sessions",
            json!({"account_id":bank["id"],"month":"2026-09"}),
        )
        .await;
    let root = format!(
        "reconciliation/sessions/{}",
        session["id"].as_str().unwrap()
    );
    let observations = client
        .call(
            "GET",
            &format!("{root}/items?side=statement"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    let observation = observations["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["amount"] == "-120.00")
        .unwrap();
    let saved=client.call("POST",&format!("{root}/amendments"),json!({"ledger_id":tx["id"],"ledger_revision":1,"observation_id":observation["id"],"proposed_amount":"-120.00","reason":"Correct transfer amount"}),Some("transfer-amendment"),Some(1)).await;
    assert_eq!(saved.0, StatusCode::OK, "{}", saved.1);
    let current = client
        .call(
            "GET",
            &format!("transactions/{}", tx["id"].as_str().unwrap()),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(current["movements"][0]["amount"], "-120.00");
    assert_eq!(current["movements"][1]["amount"], "120.00");
    let summary = client
        .call(
            "GET",
            "analytics/summary?from=2026-09-01&to=2026-10-01",
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(summary["transfer_volume"], "120.00");
    assert_eq!(summary["net_spending"], "0.00");
}

#[tokio::test]
async fn reconciliation_partial_matching_conserves_value_and_edits_invalidate() {
    let (client, pool) = setup().await;
    let bank = client.account("Bank", "bank").await;
    let food = client.category("Food", "expense").await;
    let tx = client
        .transaction("expense", "120.00", &bank, &food, "personal")
        .await;
    bank_evidence(&client, &bank).await;
    // Overlapping imports retain one immutable observation for each occurrence.
    bank_evidence(&client, &bank).await;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM bank_observations")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 2);
    let s = client
        .create(
            "reconciliation/sessions",
            json!({"account_id":bank["id"],"month":"2026-09"}),
        )
        .await;
    let root = format!("reconciliation/sessions/{}", s["id"].as_str().unwrap());
    let rows = client
        .call(
            "GET",
            &format!("{root}/items?side=statement"),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(rows.0, StatusCode::OK, "{}", rows.1);
    let obs = &rows.1["data"][0];
    let candidates = client
        .call(
            "GET",
            &format!("{root}/candidates?ledger_id={}", tx["id"].as_str().unwrap()),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(candidates.1["data"][0]["observation_id"], obs["id"]);
    assert_eq!(candidates.1["data"][0]["exact_amount"], true);
    let body = json!({"decision":"accept","allocations":[{"ledger_id":tx["id"],"ledger_revision":1,"observation_id":obs["id"],"amount":"-70.00"}]});
    let matched = client
        .call(
            "POST",
            &format!("{root}/matches"),
            body.clone(),
            Some("partial-match"),
            Some(1),
        )
        .await;
    assert_eq!(matched.0, StatusCode::OK, "{}", matched.1);
    assert_eq!(
        client
            .call(
                "POST",
                &format!("{root}/matches"),
                body.clone(),
                Some("partial-match"),
                Some(1)
            )
            .await
            .1,
        matched.1
    );
    assert_eq!(
        client
            .call(
                "POST",
                &format!("{root}/matches"),
                body.clone(),
                Some("stale-match"),
                Some(1)
            )
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        client
            .call(
                "POST",
                &format!("{root}/matches"),
                body.clone(),
                Some("over-match"),
                Some(2)
            )
            .await
            .0,
        StatusCode::CONFLICT
    );
    let mut rest = body.clone();
    rest["allocations"][0]["amount"] = json!("-50.00");
    let second = client
        .call(
            "POST",
            &format!("{root}/matches"),
            rest,
            Some("rest-match"),
            Some(2),
        )
        .await;
    assert_eq!(second.0, StatusCode::OK, "{}", second.1);
    let current = client
        .call(
            "GET",
            &format!("transactions/{}", tx["id"].as_str().unwrap()),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(current["revision"], 1);
    assert_eq!(current["reconciliation_state"], "matched");
    let statement = client
        .call(
            "GET",
            &format!(
                "accounts/{}/statements?month=2026-09",
                bank["id"].as_str().unwrap()
            ),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(statement["signed_movements"], "-120.00");
    assert_eq!(statement["ledger_unmatched_count"], 0);
    assert_eq!(statement["observation_unmatched_count"], 1);
    let close=client.call("POST",&format!("{root}/close"),json!({"reason":"Income is still unrecorded; coverage unknown.","closing_evidence":{"note":"Synthetic fixture"}}),Some("close-review"),Some(3)).await;
    assert_eq!(close.0, StatusCode::OK, "{}", close.1);
    assert_eq!(close.1["closure"]["snapshot"]["unresolved_count"], 1);
    let edited = client
        .call(
            "PATCH",
            &format!("transactions/{}", tx["id"].as_str().unwrap()),
            json!({"description":"Corrected merchant"}),
            None,
            Some(1),
        )
        .await;
    assert_eq!(edited.0, StatusCode::OK, "{}", edited.1);
    let session = client.call("GET", &root, json!({}), None, None).await.1;
    assert_eq!(session["stale"], true);
    assert_eq!(session["needs_review"], true);
    assert_eq!(session["revision"], 5);
    let active: i64 =
        sqlx::query_scalar("SELECT count(*) FROM reconciliation_links WHERE active=1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(active, 0);
    let reopen = client
        .call(
            "POST",
            &format!("{root}/reopen"),
            json!({"reason":"Review corrected merchant"}),
            Some("reopen-review"),
            Some(5),
        )
        .await;
    assert_eq!(reopen.0, StatusCode::OK, "{}", reopen.1);
    let totals = client
        .call(
            "GET",
            "analytics/summary?from=2026-09-01&to=2026-10-01",
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(totals["net_spending"], "120.00");
}

#[tokio::test]
async fn reconciliation_authorization_atomic_missing_entry_rejection_and_replay() {
    let (owner, pool) = setup().await;
    set_family_controls(&owner,true).await;
    let (partner, member) = partner(&owner).await;
    let bank = owner.account("Private", "bank").await;
    bank_evidence(&owner, &bank).await;
    let s = owner
        .create(
            "reconciliation/sessions",
            json!({"account_id":bank["id"],"month":"2026-09"}),
        )
        .await;
    let root = format!("reconciliation/sessions/{}", s["id"].as_str().unwrap());
    assert_eq!(
        partner
            .call(
                "GET",
                &format!("{root}/items?side=statement"),
                json!({}),
                None,
                None
            )
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        partner
            .call("GET", "reconciliation/sessions", json!({}), None, None)
            .await
            .1["data"],
        json!([])
    );
    let grant = format!(
        "accounts/{}/access/{}",
        bank["id"].as_str().unwrap(),
        member["id"].as_str().unwrap()
    );
    assert_eq!(
        owner
            .call("PUT", &grant, json!({"granted":true}), None, Some(1))
            .await
            .0,
        StatusCode::OK
    );
    let obs = partner
        .call(
            "GET",
            &format!("{root}/items?side=statement"),
            json!({}),
            None,
            None,
        )
        .await
        .1["data"][0]
        .clone();
    let transaction = json!({"event_type":"expense","amount":"120.00","currency":"INR","effective_date":"2026-09-15","movements":[{"account_id":bank["id"],"amount":"-120.00"}],"allocations":[{"amount":"120.00","scope":"personal"}]});
    let mut body = json!({"observation_id":obs["id"],"reason":"Confirmed missing purchase","transaction":transaction});
    body["transaction"]["movements"][0]["amount"] = json!("-119.00");
    assert_eq!(
        partner
            .call(
                "POST",
                &format!("{root}/missing-ledger-entry"),
                body.clone(),
                Some("bad-missing"),
                Some(1)
            )
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM resources WHERE kind='transactions'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
    body["transaction"]["movements"][0]["amount"] = json!("-120.00");
    let created = partner
        .call(
            "POST",
            &format!("{root}/missing-ledger-entry"),
            body.clone(),
            Some("missing"),
            Some(1),
        )
        .await;
    assert_eq!(created.0, StatusCode::OK, "{}", created.1);
    let reject = format!(
        "{root}/matches/{}/reject",
        created.1["match"]["id"].as_str().unwrap()
    );
    let rejected = partner
        .call(
            "POST",
            &reject,
            json!({"reason":"Wrong evidence","match_revision":1}),
            Some("reject"),
            Some(2),
        )
        .await;
    assert_eq!(rejected.0, StatusCode::OK, "{}", rejected.1);
    let tx = owner
        .call(
            "GET",
            &format!(
                "transactions/{}",
                created.1["transaction"]["id"].as_str().unwrap()
            ),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(tx["voided"], false);
    assert_eq!(tx["revision"], 1);
    assert_eq!(tx["reconciliation_state"], "unmatched");
    assert_eq!(
        owner
            .call("PUT", &grant, json!({"granted":false}), None, Some(2))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        partner
            .call(
                "POST",
                &format!("{root}/missing-ledger-entry"),
                body,
                Some("missing"),
                Some(1)
            )
            .await
            .0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn reconciliation_preview_corrections_and_duplicate_merges_preserve_history() {
    let (client, pool) = setup().await;
    let bank = client.account("Bank", "bank").await;
    let food = client.category("Food", "expense").await;
    let a = client
        .transaction("expense", "120.00", &bank, &food, "personal")
        .await;
    let b = client
        .transaction("expense", "120.00", &bank, &food, "personal")
        .await;
    let s = client
        .create(
            "reconciliation/sessions",
            json!({"account_id":bank["id"],"month":"2026-09"}),
        )
        .await;
    let root = format!("reconciliation/sessions/{}", s["id"].as_str().unwrap());
    let candidates = client
        .call("GET", &format!("{root}/duplicates"), json!({}), None, None)
        .await
        .1;
    assert_eq!(candidates["data"].as_array().unwrap().len(), 1);
    let path = format!(
        "{root}/duplicates/{}",
        candidates["data"][0]["id"].as_str().unwrap()
    );
    let mut body = json!({"survivor_id":a["id"],"discarded_id":b["id"],"survivor_revision":1,"discarded_revision":1});
    let preview = client
        .call(
            "POST",
            &format!("{path}/merge-preview"),
            body.clone(),
            Some("merge-preview"),
            Some(1),
        )
        .await;
    assert_eq!(preview.0, StatusCode::OK, "{}", preview.1);
    assert_eq!(preview.1["impact"]["net_spending_delta"], "-120.00");
    assert_eq!(
        preview.1["impact"]["account_movement_deltas"][0]["amount"],
        "120.00"
    );
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM resources WHERE kind='transactions' AND json_extract(document,'$.voided')=0").fetch_one(&pool).await.unwrap();
    assert_eq!(count, 2);
    body["reason"] = json!("Confirmed duplicate in source exports");
    body["preview_token"] = json!("wrong");
    assert_eq!(
        client
            .call(
                "POST",
                &format!("{path}/merge"),
                body.clone(),
                Some("bad-merge"),
                Some(1)
            )
            .await
            .0,
        StatusCode::CONFLICT
    );
    body["preview_token"] = preview.1["preview_token"].clone();
    let merge = client
        .call(
            "POST",
            &format!("{path}/merge"),
            body,
            Some("merge"),
            Some(1),
        )
        .await;
    assert_eq!(merge.0, StatusCode::OK, "{}", merge.1);
    assert_eq!(merge.1["discarded"]["voided"], true);
    assert_eq!(merge.1["discarded"]["merged_into"], a["id"]);
    assert_eq!(merge.1["survivor"]["revision"], 2);
    let mut correction = json!({"mode":"preview","ledger_id":a["id"],"ledger_revision":2,"changes":{"amount":"100.00","movements":[{"account_id":bank["id"],"amount":"-100.00"}],"allocations":[{"category_id":food["id"],"amount":"100.00","scope":"personal"}]}});
    let preview = client
        .call(
            "POST",
            &format!("{root}/corrections"),
            correction.clone(),
            Some("correct-preview"),
            Some(2),
        )
        .await;
    assert_eq!(preview.0, StatusCode::OK, "{}", preview.1);
    assert_eq!(preview.1["impact"]["net_spending_delta"], "-20.00");
    correction["mode"] = json!("apply");
    correction["preview_token"] = preview.1["preview_token"].clone();
    correction["reason"] = json!("Corrected receipt amount");
    let applied = client
        .call(
            "POST",
            &format!("{root}/corrections"),
            correction.clone(),
            Some("apply-correction"),
            Some(2),
        )
        .await;
    assert_eq!(applied.0, StatusCode::OK, "{}", applied.1);
    assert_eq!(applied.1["transaction"]["revision"], 3);
    assert_eq!(
        client
            .call(
                "POST",
                &format!("{root}/corrections"),
                correction,
                Some("stale-correction"),
                Some(3)
            )
            .await
            .0,
        StatusCode::CONFLICT
    );
    let history = client
        .call(
            "GET",
            &format!("transactions/{}/revisions", b["id"].as_str().unwrap()),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(history["data"][1]["action"], "duplicate_merged");
    let total = client
        .call(
            "GET",
            "analytics/summary?from=2026-09-01&to=2026-10-01",
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(total["net_spending"], "100.00");
}

#[tokio::test]
async fn bank_observation_identity_includes_direction_reference_and_survives_recovery() {
    let (client, pool) = setup().await;
    let bank = client.account("Bank", "bank").await;
    let bytes=b"Date,Debit,Credit,Description,Currency,Reference\n2026-09-15,10.00,,Same,INR,A\n2026-09-15,,10.00,Same,INR,A\n2026-09-15,10.00,,Same,INR,B\n";
    let (_,upload)=upload_file(&client,json!({"files":[{"source_kind":"bank_statement","mapping":{"account_id":bank["id"],"currency":"INR"}}]}),"bank.csv",bytes,"directions").await;
    let batch = upload["id"].as_str().unwrap();
    wait_for_file(&client, batch, upload["files"][0]["id"].as_str().unwrap()).await;
    let rev = client
        .call("GET", &format!("imports/{batch}"), json!({}), None, None)
        .await
        .1["revision"]
        .as_i64()
        .unwrap();
    let commit = client
        .call(
            "POST",
            &format!("imports/{batch}/commit"),
            json!({}),
            Some("directions-commit"),
            Some(rev),
        )
        .await;
    assert_eq!(commit.0, StatusCode::OK, "{}", commit.1);
    assert_eq!(commit.1["counts"]["observations"], 3);
    let before: Vec<String> =
        sqlx::query_scalar("SELECT document FROM bank_observations ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
    // Simulate the old unsigned fingerprint and its combined occurrence ordinals.
    let legacy = finwise_api::auth::hash(&json!({"event_type":"observation","effective_date":"2026-09-15","currency":"INR","amount":"10.00","source_account":null,"source_category":null,"source_subcategory":null,"description":"Same","note":null}).to_string());
    for doc in &before {
        let doc: Value = serde_json::from_str(doc).unwrap();
        sqlx::query("UPDATE import_occurrences SET fingerprint=?,occurrence=? WHERE id=?")
            .bind(&legacy)
            .bind(doc["raw_row_ref"]["row_number"].as_i64().unwrap() - 1)
            .bind(doc["id"].as_str().unwrap())
            .execute(&pool)
            .await
            .unwrap();
    }
    // Startup must recover the original IDs and split ordinals, exactly once.
    sqlx::query("DELETE FROM bank_observations")
        .execute(&pool)
        .await
        .unwrap();
    finwise_api::imports::recover(&pool).await.unwrap();
    finwise_api::imports::recover(&pool).await.unwrap();
    let after: Vec<String> =
        sqlx::query_scalar("SELECT document FROM bank_observations ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(before, after);
    let ordinals: Vec<i64> = sqlx::query_scalar("SELECT occurrence FROM import_occurrences")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(ordinals, vec![1, 1, 1]);
}

/// Opt-in local acceptance test. Never copy personal workbooks into test fixtures.
#[tokio::test]
#[ignore = "requires FINWISE_TEST_WORKBOOK pointing to a local Money Manager XLSX"]
async fn real_money_manager_workbook_import() {
    use finwise_api::{
        domain::{format_money, money},
        import_parse,
    };
    use std::collections::{BTreeMap, BTreeSet};
    let path = std::env::var("FINWISE_TEST_WORKBOOK").expect("Set FINWISE_TEST_WORKBOOK");
    let bytes = std::fs::read(path).expect("Read local workbook");
    let parsed = import_parse::parse_xlsx(&bytes).expect("Parse XLSX");
    let rows: Vec<Value> = parsed
        .rows
        .iter()
        .map(|r| import_parse::normalize(&parsed, r, "money_manager", None))
        .collect();
    assert!(!rows.is_empty());
    println!(
        "Workbook fields: description populated on {} rows; note populated on {} rows; category populated on {} rows.",
        rows.iter()
            .filter(|r| r["description"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty()))
            .count(),
        rows.iter()
            .filter(|r| r["note"].as_str().is_some_and(|s| !s.trim().is_empty()))
            .count(),
        rows.iter()
            .filter(|r| r["source_category"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty()))
            .count()
    );
    let mut labels = BTreeSet::new();
    let mut kinds = BTreeMap::<String, usize>::new();
    let mut categories = BTreeSet::new();
    let mut totals = BTreeMap::<String, i64>::new();
    for row in &rows {
        assert!(
            row["issues"].as_array().unwrap().is_empty(),
            "Source row has normalization issues"
        );
        labels.insert(row["source_account"].as_str().unwrap().trim().to_owned());
        let kind = row["event_type"].as_str().unwrap();
        *kinds.entry(kind.into()).or_default() += 1;
        *totals.entry(kind.into()).or_default() +=
            money(row["amount"].as_str().unwrap(), "INR").unwrap();
        if ["expense", "income"].contains(&kind) {
            categories.insert((
                row["source_category"].as_str().unwrap().trim().to_owned(),
                row["source_subcategory"]
                    .as_str()
                    .unwrap()
                    .trim()
                    .to_owned(),
                kind.to_owned(),
            ));
        }
    }
    let (client, pool) = setup().await;
    let mut aliases = json!({});
    for label in &labels {
        aliases[label] = client.account(label, "bank").await["id"].clone();
    }
    let mut mappings = Vec::new();
    for (label, sub, kind) in &categories {
        let category = client.category(&format!("{label} {sub}"), kind).await;
        mappings.push(json!({"source_label":label,"subcategory":sub,"event_kind":kind,"category_id":category["id"]}));
    }
    let manifest = json!({"files":[{"source_kind":"money_manager","mapping":{"account_aliases":aliases,"category_mappings":mappings}}]});
    let mut first_count = 0;
    for attempt in 0..2 {
        let (status, upload) = upload_file(
            &client,
            manifest.clone(),
            "local-acceptance.xlsx",
            &bytes,
            &format!("real-upload-{attempt}"),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        let batch = upload["id"].as_str().unwrap();
        let file = upload["files"][0]["id"].as_str().unwrap();
        wait_for_file(&client, batch, file).await;
        let preview = client
            .call(
                "GET",
                &format!("imports/{batch}/preview?file_id={file}&limit=200"),
                json!({}),
                None,
                None,
            )
            .await;
        assert_eq!(preview.0, StatusCode::OK);
        assert_eq!(
            preview.1["meta"]["row_count"].as_u64().unwrap() as usize,
            rows.len()
        );
        assert_eq!(
            preview.1["meta"]["unresolved_count"], 0,
            "Preview has unresolved rows"
        );
        let revision = client
            .call("GET", &format!("imports/{batch}"), json!({}), None, None)
            .await
            .1["revision"]
            .as_i64()
            .unwrap();
        let result = client
            .call(
                "POST",
                &format!("imports/{batch}/commit"),
                json!({}),
                Some(&format!("real-commit-{attempt}")),
                Some(revision),
            )
            .await;
        assert_eq!(result.0, StatusCode::OK);
        assert_eq!(
            result.1["counts"]["pending_review"], 0,
            "Transfer or duplicate review remains"
        );
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM resources WHERE kind='transactions'")
                .fetch_one(&pool)
                .await
                .unwrap();
        if attempt == 0 {
            first_count = count;
            let candidate = rows
                .iter()
                .enumerate()
                .find(|(_, r)| {
                    ["expense", "income"].contains(&r["event_type"].as_str().unwrap_or(""))
                        && r["source_description"]
                            .as_str()
                            .unwrap_or("")
                            .trim()
                            .is_empty()
                        && !r["note"].as_str().unwrap_or("").trim().is_empty()
                })
                .unwrap();
            let row_number = parsed.rows[candidate.0].row_number as i64;
            let items = client
                .call("GET", "transactions?limit=200", json!({}), None, None)
                .await
                .1;
            let transaction = items["data"]
                .as_array()
                .unwrap()
                .iter()
                .find(|v| {
                    v["source_refs"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|r| r["row_number"] == row_number && r["file_id"] == file)
                })
                .unwrap();
            assert_eq!(transaction["description"], candidate.1["note"]);
        } else {
            assert_eq!(count, first_count, "Repeated import created events");
            assert_eq!(result.1["counts"]["created"], 0);
            assert_eq!(result.1["counts"]["paired_transfers"], 0);
        }
        assert_eq!(
            count as usize,
            kinds.get("expense").unwrap_or(&0)
                + kinds.get("income").unwrap_or(&0)
                + kinds.get("transfer_out").unwrap_or(&0)
        );
    }
    let first = rows
        .iter()
        .map(|r| r["effective_date"].as_str().unwrap())
        .min()
        .unwrap();
    let last = rows
        .iter()
        .map(|r| r["effective_date"].as_str().unwrap())
        .max()
        .unwrap();
    let end = finwise_api::domain::date(last).unwrap().succ_opt().unwrap();
    let report = client
        .call(
            "GET",
            &format!("analytics/summary?from={first}&to={end}"),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(report.0, StatusCode::OK);
    for (field, kind) in [
        ("net_spending", "expense"),
        ("income", "income"),
        ("transfer_volume", "transfer_out"),
    ] {
        assert_eq!(
            report.1[field],
            format_money(*totals.get(kind).unwrap_or(&0), "INR").unwrap(),
            "Report disagrees with source totals"
        );
    }
    println!(
        "Money Manager acceptance: {} rows, {} accounts, {} category/subcategory/kind mappings, {} events; event counts {:?}; dates {} through {}. Exact totals and duplicate re-import passed. Temporary database only.",
        rows.len(),
        labels.len(),
        categories.len(),
        first_count,
        kinds,
        first,
        last
    );
}

#[tokio::test]
async fn money_manager_note_fills_description_and_repeat_import_reuses_legacy_occurrence() {
    let (client, pool) = setup().await;
    let account = client.account("Bank", "bank").await;
    let category = client.category("Groceries", "expense").await;
    let bytes=b"Period,Income/Expense,Accounts,Category,Subcategory,Amount,Currency,Description,Note\n2026-09-15,Exp.,Bank,Groceries,,12.34,INR,,Synthetic receipt note\n";
    let mapping = json!({"account_aliases":{"Bank":account["id"]},"category_mappings":[{"source_label":"Groceries","event_kind":"expense","category_id":category["id"]}]});
    let mut original_id = String::new();
    for index in 0..2 {
        let (_, uploaded) = upload_file(
            &client,
            json!({"files":[{"source_kind":"money_manager","mapping":mapping}]}),
            "note.csv",
            bytes,
            &format!("note-upload-{index}"),
        )
        .await;
        let batch = uploaded["id"].as_str().unwrap();
        let file = uploaded["files"][0]["id"].as_str().unwrap();
        wait_for_file(&client, batch, file).await;
        let preview = client
            .call(
                "GET",
                &format!("imports/{batch}/preview?file_id={file}"),
                json!({}),
                None,
                None,
            )
            .await
            .1;
        assert_eq!(preview["data"][0]["description"], "Synthetic receipt note");
        assert_eq!(preview["data"][0]["source_description"], "");
        let revision = client
            .call("GET", &format!("imports/{batch}"), json!({}), None, None)
            .await
            .1["revision"]
            .as_i64()
            .unwrap();
        let committed = client
            .call(
                "POST",
                &format!("imports/{batch}/commit"),
                json!({"files":[file]}),
                Some(&format!("note-commit-{index}")),
                Some(revision),
            )
            .await;
        assert_eq!(committed.0, StatusCode::OK, "{}", committed.1);
        assert_eq!(
            committed.1["counts"]["created"],
            if index == 0 { 1 } else { 0 }
        );
        let transactions = client
            .call("GET", "transactions", json!({}), None, None)
            .await
            .1;
        assert_eq!(transactions["data"].as_array().unwrap().len(), 1);
        let item = &transactions["data"][0];
        assert_eq!(item["description"], "Synthetic receipt note");
        if index == 0 {
            original_id = item["id"].as_str().unwrap().into();
            // Emulate an entry committed by the previous parser before Note fallback.
            sqlx::query(
                "UPDATE resources SET document=json_set(document,'$.description','') WHERE id=?",
            )
            .bind(&original_id)
            .execute(&pool)
            .await
            .unwrap();
            finwise_api::imports::recover(&pool).await.unwrap();
            finwise_api::imports::recover(&pool).await.unwrap();
            let repaired = client
                .call(
                    "GET",
                    &format!("transactions/{original_id}"),
                    json!({}),
                    None,
                    None,
                )
                .await
                .1;
            assert_eq!(repaired["description"], "Synthetic receipt note");
            assert_eq!(repaired["revision"], 2);
            let revisions = client
                .call(
                    "GET",
                    &format!("transactions/{original_id}/revisions"),
                    json!({}),
                    None,
                    None,
                )
                .await
                .1;
            assert_eq!(
                revisions["data"][1]["action"],
                "source_description_repaired"
            );
        } else {
            assert_eq!(item["id"], original_id);
        }
    }
}

#[tokio::test]
async fn money_manager_queue_and_card_due_are_revisioned() {
    let (client, _) = setup().await;
    let bank = client.account("Current", "bank").await;
    let bank_id = bank["id"].as_str().unwrap();
    let card = client
        .call(
            "PATCH",
            &format!("accounts/{bank_id}"),
            json!({"subtype":"credit_card","card_due":{"amount":"250.00","due_date":"2026-10-15"}}),
            None,
            Some(1),
        )
        .await;
    assert_eq!(card.0, StatusCode::OK, "{}", card.1);
    assert_eq!(card.1["balance"]["basis"], "amount_owed");
    assert_eq!(card.1["card_due"]["amount"], "250.00");
    let category = client.category("Food", "expense").await;
    let entry = client
        .transaction("expense", "25.00", &card.1, &category, "personal")
        .await;
    let queue = client
        .call(
            "GET",
            "money-manager/changes?limit=200",
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(queue.0, StatusCode::OK, "{}", queue.1);
    assert!(
        queue.1["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["id"] == entry["id"])
    );
    let entry_id = entry["id"].as_str().unwrap();
    let sync_path = format!("money-manager/changes/{entry_id}/sync");
    let synced = client
        .call(
            "POST",
            &sync_path,
            json!({"synced":true}),
            Some("sync-entry"),
            Some(1),
        )
        .await;
    assert_eq!(synced.0, StatusCode::OK, "{}", synced.1);
    assert!(synced.1["money_manager_synced_at"].is_string());
    let queue = client
        .call(
            "GET",
            "money-manager/changes?limit=200",
            json!({}),
            None,
            None,
        )
        .await;
    assert!(
        !queue.1["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["id"] == entry["id"])
    );
    let done = client
        .call(
            "GET",
            "money-manager/changes?include_done=true&limit=200",
            json!({}),
            None,
            None,
        )
        .await;
    assert!(
        done.1["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["id"] == entry["id"] && v["money_manager_synced_at"].is_string())
    );
}

#[tokio::test]
async fn card_conversion_needs_no_statement_due_amount() {
    let (client, _) = setup().await;
    let bank = client.create("accounts", json!({"name":"Card import","subtype":"bank","currency":"INR","opening_balance":{"amount":"0.00","as_of":"2026-09-01T00:00:00+05:30"}})).await;
    let food = client.category("Food", "expense").await;
    client
        .transaction("expense", "125.00", &bank, &food, "personal")
        .await;
    let path = format!("accounts/{}", bank["id"].as_str().unwrap());
    let converted = client
        .call(
            "PATCH",
            &path,
            json!({"subtype":"credit_card"}),
            None,
            Some(1),
        )
        .await;
    assert_eq!(converted.0, StatusCode::OK, "{}", converted.1);
    assert!(converted.1["card_due"].is_null());
    let balance = client
        .call(
            "GET",
            &format!("{path}/balance-at?as_of=2026-09-30T23%3A59%3A00%2B05%3A30"),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(balance.1["basis"], "amount_owed");
    assert_eq!(balance.1["amount"], "125.00");
    let reminder = client
        .call(
            "PATCH",
            &path,
            json!({"card_due":{"due_date":"2026-10-15"}}),
            None,
            Some(2),
        )
        .await;
    assert_eq!(reminder.0, StatusCode::OK, "{}", reminder.1);
    assert_eq!(reminder.1["card_due"]["due_date"], "2026-10-15");
    assert!(reminder.1["card_due"]["amount"].is_null());
}

#[tokio::test]
async fn same_time_group_exposes_combined_movement_not_single_row_movement() {
    let (client, _) = setup().await;
    let bank = client.create("accounts", json!({"name":"Bank","subtype":"bank","currency":"INR","opening_balance":{"amount":"12328.00","as_of":"2026-04-30T13:02:00+05:30"}})).await;
    let category = client.category("Family", "expense").await;
    for amount in ["50000.00", "20000.00", "11000.00"] {
        let mut input = transaction("expense", amount, &bank, &category, "personal");
        input["effective_date"] = json!("2026-05-01");
        client.create("transactions", input).await;
    }
    let account_id = bank["id"].as_str().unwrap();
    let ledger = client
        .call(
            "GET",
            &format!("accounts/{account_id}/ledger?from=2026-05-01&to=2026-05-02"),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(ledger.0, StatusCode::OK, "{}", ledger.1);
    let rows = ledger.1["data"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    for row in rows {
        assert_eq!(row["same_time_count"], 3);
        assert_eq!(row["same_time_group_movement"], "-81000.00");
        assert_eq!(row["balance_after"], "-68672.00");
    }
}

#[tokio::test]
async fn date_only_transaction_is_assumed_at_ten_am_account_local_time() {
    let (client, _) = setup().await;
    let account = client.create("accounts", json!({"name":"Bank","subtype":"bank","currency":"INR","timezone":"Asia/Kolkata","opening_balance":{"amount":"100.00","as_of":"2026-09-15T00:00:00+05:30"}})).await;
    let category = client.category("Food", "expense").await;
    client
        .transaction("expense", "20.00", &account, &category, "personal")
        .await;
    let account_id = account["id"].as_str().unwrap();
    let before = client
        .call(
            "GET",
            &format!("accounts/{account_id}/balance-at?as_of=2026-09-15T09%3A59%3A00%2B05%3A30"),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(before.1["amount"], "100.00");
    let after = client
        .call(
            "GET",
            &format!("accounts/{account_id}/balance-at?as_of=2026-09-15T10%3A00%3A00%2B05%3A30"),
            json!({}),
            None,
            None,
        )
        .await;
    assert_eq!(after.1["amount"], "80.00");
    let ledger = client
        .call(
            "GET",
            &format!("accounts/{account_id}/ledger"),
            json!({}),
            None,
            None,
        )
        .await;
    let movement = ledger.1["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["transaction_id"].is_string())
        .unwrap();
    assert_eq!(movement["effective_at"], "2026-09-15T04:30:00+00:00");
}

#[tokio::test]
async fn net_spend_matches_debit_and_refund_together() {
    let (client, _) = setup().await;
    let bank = client.account("Bank", "bank").await;
    let food = client.category("Travel", "expense").await;
    let expense = client
        .transaction("expense", "4348.00", &bank, &food, "personal")
        .await;
    let csv = b"Date,Debit,Credit,Description,Currency\n2026-09-15,7663.00,,Purchase,INR\n2026-09-15,,3315.00,Refund,INR\n";
    let key = uuid::Uuid::new_v4().to_string();
    let (status, upload) = upload_file(&client, json!({"files":[{"source_kind":"bank_statement","mapping":{"account_id":bank["id"],"currency":"INR"}}]}), "refund.csv", csv, &key).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{upload}");
    let batch = upload["id"].as_str().unwrap();
    wait_for_file(&client, batch, upload["files"][0]["id"].as_str().unwrap()).await;
    let revision = client
        .call("GET", &format!("imports/{batch}"), json!({}), None, None)
        .await
        .1["revision"]
        .as_i64()
        .unwrap();
    let committed = client
        .call(
            "POST",
            &format!("imports/{batch}/commit"),
            json!({}),
            Some("refund-commit"),
            Some(revision),
        )
        .await;
    assert_eq!(committed.0, StatusCode::OK, "{}", committed.1);
    let session = client
        .create(
            "reconciliation/sessions",
            json!({"account_id":bank["id"],"month":"2026-09"}),
        )
        .await;
    let root = format!(
        "reconciliation/sessions/{}",
        session["id"].as_str().unwrap()
    );
    let statement = client
        .call(
            "GET",
            &format!("{root}/items?side=statement"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    let rows = statement["data"].as_array().unwrap();
    let debit = rows.iter().find(|v| v["amount"] == "-7663.00").unwrap();
    let refund = rows.iter().find(|v| v["amount"] == "3315.00").unwrap();
    let matched = client.call("POST", &format!("{root}/matches"), json!({"decision":"accept","allocations":[
        {"ledger_id":expense["id"],"ledger_revision":1,"observation_id":debit["id"],"amount":"-7663.00"},
        {"ledger_id":expense["id"],"ledger_revision":1,"observation_id":refund["id"],"amount":"3315.00"}
    ]}), Some("net-refund-match"), Some(1)).await;
    assert_eq!(matched.0, StatusCode::OK, "{}", matched.1);
    let ledger = client
        .call(
            "GET",
            &format!("{root}/items?side=ledger"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert_eq!(ledger["data"][0]["state"], "matched");
    assert_eq!(ledger["data"][0]["amount"], "-4348.00");
    let statement = client
        .call(
            "GET",
            &format!("{root}/items?side=statement"),
            json!({}),
            None,
            None,
        )
        .await
        .1;
    assert!(
        statement["data"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["state"] == "matched")
    );
}

#[tokio::test]
async fn statement_credit_can_be_created_as_refund() {
    let (client, _) = setup().await;
    let bank = client.account("Bank", "bank").await;
    let food = client.category("Travel", "expense").await;
    let csv = b"Date,Debit,Credit,Description,Currency\n2026-09-15,,3315.00,Travel refund,INR\n";
    let key = uuid::Uuid::new_v4().to_string();
    let (status, upload) = upload_file(&client, json!({"files":[{"source_kind":"bank_statement","mapping":{"account_id":bank["id"],"currency":"INR"}}]}), "statement-refund.csv", csv, &key).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{upload}");
    let batch = upload["id"].as_str().unwrap();
    wait_for_file(&client, batch, upload["files"][0]["id"].as_str().unwrap()).await;
    let revision = client.call("GET", &format!("imports/{batch}"), json!({}), None, None).await.1["revision"].as_i64().unwrap();
    let committed = client.call("POST", &format!("imports/{batch}/commit"), json!({}), Some("statement-refund-commit"), Some(revision)).await;
    assert_eq!(committed.0, StatusCode::OK, "{}", committed.1);
    let session = client.create("reconciliation/sessions", json!({"account_id":bank["id"],"month":"2026-09"})).await;
    let root = format!("reconciliation/sessions/{}", session["id"].as_str().unwrap());
    let statement = client.call("GET", &format!("{root}/items?side=statement"), json!({}), None, None).await.1;
    let observation_id = statement["data"][0]["id"].clone();
    let body = json!({"observation_ids":[observation_id],"event_type":"refund","description":"Travel refund","effective_date":"2026-09-15","category_id":food["id"],"scope":"personal","reason":"Refund missing from ledger"});
    let invalid = client.call("POST", &format!("{root}/created-ledger-entries"), json!({"observation_ids":[statement["data"][0]["id"]],"event_type":"expense","description":"Wrong direction","effective_date":"2026-09-15","category_id":food["id"],"scope":"personal","reason":"Direction check"}), Some("invalid-statement-expense"), Some(1)).await;
    assert_eq!(invalid.0, StatusCode::BAD_REQUEST);
    let created = client.call("POST", &format!("{root}/created-ledger-entries"), body, Some("create-statement-refund"), Some(1)).await;
    assert_eq!(created.0, StatusCode::OK, "{}", created.1);
    assert_eq!(created.1["transaction"]["event_type"], "refund");
    assert_eq!(created.1["transaction"]["movements"][0]["amount"], "3315.00");
    let summary = client.call("GET", "analytics/summary?from=2026-09-01&to=2026-10-01", json!({}), None, None).await.1;
    assert_eq!(summary["net_spending"], "-3315.00");
}

#[tokio::test]
async fn independent_mode_keeps_imports_and_excludes_new_money_manager_work() {
    let (owner, _) = setup().await;
    let settings = owner.call("GET", "settings/household", json!({}), None, None).await.1;
    assert_ne!(settings["money_manager_extension"], false);
    let changed = owner.call("PATCH", "settings/household", json!({"money_manager_extension":false}), None, settings["revision"].as_i64()).await;
    assert_eq!(changed.0, StatusCode::OK, "{}", changed.1);
    assert_eq!(changed.1["money_manager_extension"], false);
    let account = owner.account("Cash", "cash").await;
    let category = owner.category("Food", "expense").await;
    let entry = owner.transaction("expense", "12.00", &account, &category, "personal").await;
    assert_eq!(entry["money_manager_excluded"], true);
    assert_eq!(owner.call("GET", "money-manager/changes", json!({}), None, None).await.0, StatusCode::NOT_FOUND);
    let upload = owner.call("GET", "imports", json!({}), None, None).await;
    assert_eq!(upload.0, StatusCode::OK, "{}", upload.1);
    let restored = owner.call("PATCH", "settings/household", json!({"money_manager_extension":true}), None, changed.1["revision"].as_i64()).await;
    assert_eq!(restored.0, StatusCode::OK, "{}", restored.1);
    let queue = owner.call("GET", "money-manager/changes", json!({}), None, None).await;
    assert_eq!(queue.0, StatusCode::OK, "{}", queue.1);
    assert!(!queue.1["data"].as_array().unwrap().iter().any(|row| row["id"] == entry["id"]));
}

#[tokio::test]
async fn independent_amendment_needs_no_money_manager_reason() {
    let (owner, _) = setup().await;
    let bank = owner.create("accounts", json!({"name":"Bank","subtype":"bank","currency":"INR","opening_balance":{"amount":"1000.00","as_of":"2026-09-01T00:00:00+05:30"}})).await;
    let food = owner.category("Food", "expense").await;
    let tx = owner.transaction("expense", "100.00", &bank, &food, "personal").await;
    bank_evidence(&owner, &bank).await;
    let settings = owner.call("GET", "settings/household", json!({}), None, None).await.1;
    let mode = owner.call("PATCH", "settings/household", json!({"money_manager_extension":false}), None, settings["revision"].as_i64()).await;
    assert_eq!(mode.0, StatusCode::OK, "{}", mode.1);
    let session = owner.create("reconciliation/sessions", json!({"account_id":bank["id"],"month":"2026-09"})).await;
    let root = format!("reconciliation/sessions/{}", session["id"].as_str().unwrap());
    let observations = owner.call("GET", &format!("{root}/items?side=statement"), json!({}), None, None).await.1;
    let observation = observations["data"].as_array().unwrap().iter().find(|v| v["amount"] == "-120.00").unwrap();
    let saved = owner.call("POST", &format!("{root}/amendments"), json!({"ledger_id":tx["id"],"ledger_revision":tx["revision"],"observation_id":observation["id"],"proposed_amount":"-120.00"}), Some("independent-amendment"), Some(1)).await;
    assert_eq!(saved.0, StatusCode::OK, "{}", saved.1);
    assert_eq!(saved.1["status"], "applied");
    let amended = owner.call("GET", &format!("transactions/{}", tx["id"].as_str().unwrap()), json!({}), None, None).await.1;
    assert_eq!(amended["money_manager_excluded"], true);
    assert_eq!(amended["amount"], "120.00");
}

#[tokio::test]
async fn investment_pages_keep_calculations_and_reject_changed_snapshots() {
    let (client, _) = setup().await;
    for name in ["Fund A", "Fund B", "Fund C"] {
        client.create("investments", json!({"name":name,"type":"investment","currency":"INR","initial_record":{"month":"2026-09","principal":"100.00","current_value":"125.00"}})).await;
    }
    let first = client.call("GET", "investments?limit=1", json!({}), None, None).await;
    assert_eq!(first.0, StatusCode::OK);
    let row = &first.1["data"][0];
    assert_eq!(row["gain_loss"], "25.00");
    let detail = client.call("GET", &format!("investments/{}", row["id"].as_str().unwrap()), json!({}), None, None).await;
    assert_eq!(*row, detail.1);
    let path = format!("investments?limit=1&cursor={}", first.1["page"]["next_cursor"].as_str().unwrap());
    let second = client.call("GET", &path, json!({}), None, None).await;
    assert_eq!(second.0, StatusCode::OK);
    assert_ne!(second.1["data"][0]["id"], row["id"]);
    assert_eq!(second.1["data"][0]["gain_loss"], "25.00");
    client.create("investments", json!({"name":"New fund","type":"investment","currency":"INR"})).await;
    assert_eq!(client.call("GET", &path, json!({}), None, None).await.0, StatusCode::CONFLICT);
}

#[tokio::test]
async fn explicit_subscriptions_group_different_descriptions_without_duplicate_payments() {
    let (client, _) = setup().await;
    let account = client.account("Card", "credit_card").await;
    let category = client.create("categories", json!({"name":"Subscriptions","kind":"expense","tracking_type":"subscription"})).await;
    let mut first = transaction("expense", "99.00", &account, &category, "personal");
    first["description"] = json!("A");
    first["subscription"] = json!({"name":"Music membership"});
    let first = client.create("transactions", first).await;
    let rows = client.call("GET", "recurring-transactions", json!({}), None, None).await.1;
    assert_eq!(rows["data"].as_array().unwrap().len(), 1);
    let key = rows["data"][0]["key"].as_str().unwrap();
    assert_eq!(rows["data"][0]["name"], "Music membership");
    assert_eq!(rows["data"][0]["count"], 1);
    let mut second = transaction("expense", "109.00", &account, &category, "personal");
    second["description"] = json!("Different billing reference");
    let second = client.create("transactions", second).await;
    let link = json!({"transaction_id":second["id"],"key":key});
    let saved = client.call("POST", "recurring-transactions/link", link.clone(), Some("connect-payment"), None).await;
    assert_eq!(saved.0, StatusCode::OK, "{}", saved.1);
    let replay = client.call("POST", "recurring-transactions/link", link, Some("connect-payment"), None).await;
    assert_eq!(saved.1, replay.1);
    let rows = client.call("GET", "recurring-transactions", json!({}), None, None).await.1;
    assert_eq!(rows["data"].as_array().unwrap().len(), 1);
    assert_eq!(rows["data"][0]["count"], 2);
    assert_eq!(rows["data"][0]["min_amount"], "99.00");
    assert_eq!(rows["data"][0]["max_amount"], "109.00");
    let path = format!("transactions/{}", second["id"].as_str().unwrap());
    let edited = client.call("PATCH", &path, json!({"subscription":{"name":"Separate service"}}), None, Some(1)).await;
    assert_eq!(edited.0, StatusCode::OK, "{}", edited.1);
    let rows = client.call("GET", "recurring-transactions", json!({}), None, None).await.1;
    assert_eq!(rows["data"].as_array().unwrap().len(), 2);
    assert!(rows["data"].as_array().unwrap().iter().all(|row| row["count"] == 1));
    let deleted = client.call("DELETE", &format!("transactions/{}", first["id"].as_str().unwrap()), json!({"reason":"Removed payment"}), None, Some(1)).await;
    assert_eq!(deleted.0, StatusCode::NO_CONTENT);
    let rows = client.call("GET", "recurring-transactions", json!({}), None, None).await.1;
    assert_eq!(rows["data"].as_array().unwrap().len(), 1);
    assert_eq!(rows["data"][0]["name"], "Separate service");
}

#[tokio::test]
async fn subscription_assignment_is_atomic_and_respects_account_privacy() {
    let (owner, pool) = setup().await;
    let (member, _) = partner(&owner).await;
    let account = owner.create("accounts", json!({"name":"Private","subtype":"bank","currency":"INR","visibility":"private"})).await;
    let category = owner.category("Subscriptions", "expense").await;
    let mut body = transaction("expense", "20.00", &account, &category, "personal");
    body["subscription"] = json!({"name":"Private service"});
    let saved = owner.create("transactions", body.clone()).await;
    let key = owner.call("GET", "recurring-transactions", json!({}), None, None).await.1["data"][0]["key"].as_str().unwrap().to_owned();
    assert!(member.call("GET", "recurring-transactions", json!({}), None, None).await.1["data"].as_array().unwrap().is_empty());
    assert_eq!(member.call("POST", "recurring-transactions/link", json!({"transaction_id":saved["id"],"name":"Hidden"}), Some("private-link-attempt"), None).await.0, StatusCode::NOT_FOUND);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM resources WHERE kind='transactions'").fetch_one(&pool).await.unwrap();
    body["subscription"] = json!({"key":"inaccessible-subscription"});
    assert_eq!(owner.call("POST", "transactions", body, Some("invalid-subscription-create"), None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM resources WHERE kind='transactions'").fetch_one(&pool).await.unwrap(), count);
    let other_account = owner.account("Other card", "credit_card").await;
    let other = owner.transaction("expense", "20.00", &other_account, &category, "personal").await;
    assert_eq!(owner.call("POST", "recurring-transactions/link", json!({"transaction_id":other["id"],"key":key}), Some("different-account-link"), None).await.0, StatusCode::BAD_REQUEST);
    let path = format!("transactions/{}", saved["id"].as_str().unwrap());
    let invalid = owner.call("PATCH", &path, json!({"description":"Should roll back","subscription":{"name":" "}}), None, Some(1)).await;
    assert_eq!(invalid.0, StatusCode::BAD_REQUEST);
    assert_eq!(owner.call("GET", &path, json!({}), None, None).await.1["revision"], 1);
}

// Classification is independent from the imported ledger and applies to all report consumers.
async fn classify(client: &Client, tx: &Value, body: Value) -> Value {
    let result=client.call("POST",&format!("transactions/{}/classification",tx["id"].as_str().unwrap()),body,Some(&uuid::Uuid::new_v4().to_string()),tx["revision"].as_i64()).await;
    assert_eq!(result.0,StatusCode::OK,"{}",result.1);result.1
}
async fn classified_summary(client: &Client, scope: &str) -> Value {
    let result=client.call("GET",&format!("analytics/summary?from=2026-09-01&to=2026-10-01&scope={scope}"),json!({}),None,None).await;
    assert_eq!(result.0,StatusCode::OK,"{}",result.1);result.1
}
#[tokio::test]
async fn classification_splits_reimbursements_debt_and_exact_reporting() {
    let (c,_)=setup().await;
    let bank=c.account("Bank","bank").await;let food=c.category("Food","expense").await;let salary=c.category("Salary","income").await;
    c.transaction("income","1000.01",&bank,&salary,"personal").await;
    let expense=c.transaction("expense","100.03",&bank,&food,"personal").await;
    let expense=classify(&c,&expense,json!({"transaction_type":"expense","splits":[{"amount":"60.01","scope":"personal","transaction_type":"expense","category_id":food["id"]},{"amount":"40.02","scope":"personal","transaction_type":"debt"}]})).await;
    let reimb=c.transaction("income","40.02",&bank,&salary,"personal").await;
    classify(&c,&reimb,json!({"transaction_type":"reimbursement","linked_transaction_id":expense["id"]})).await;
    let offset=c.transaction("income","10.01",&bank,&salary,"personal").await;
    classify(&c,&offset,json!({"transaction_type":"reimbursement","linked_transaction_id":expense["id"],"splits":[{"amount":"10.01","scope":"personal","transaction_type":"reimbursement","offset_expense":true}]})).await;
    let investment=c.transaction("expense","20.02",&bank,&food,"personal").await;
    classify(&c,&investment,json!({"transaction_type":"investment"})).await;
    let debt=c.transaction("income","300.03",&bank,&salary,"personal").await;
    classify(&c,&debt,json!({"transaction_type":"debt"})).await;
    let unknown=c.transaction("expense","7.07",&bank,&food,"personal").await;
    classify(&c,&unknown,json!({"transaction_type":"unknown"})).await;
    let summary=classified_summary(&c,"personal").await;
    assert_eq!(summary["earned_income"],"1000.01");assert_eq!(summary["actual_spending"],"50.00");assert_eq!(summary["net_invested"],"20.02");assert_eq!(summary["economic_surplus"],"950.01");assert_eq!(summary["after_investment_cash_flow"],"929.99");
    assert_eq!(summary["reconciliation"]["unknown_debits"],"7.07");
    assert_eq!(summary["raw_credits"],"1350.07");assert_eq!(summary["raw_debits"],"127.12");
    let category=c.call("GET","analytics/categories?from=2026-09-01&to=2026-10-01",json!({}),None,None).await.1;
    let net=category["data"].as_array().unwrap().iter().map(|r|finwise_api::domain::money(r["amount"].as_str().unwrap(),"INR").unwrap()).sum::<i64>();assert_eq!(net,5000);
    let read=c.call("GET",&format!("transactions/{}",expense["id"].as_str().unwrap()),json!({}),None,None).await.1;
    assert_eq!(read["amount"],"100.03");assert_eq!(read["movements"][0]["amount"],"-100.03");assert_eq!(read["event_type"],"expense");
    let excessive=c.transaction("income","60.01",&bank,&salary,"personal").await;
    let rejected=c.call("POST",&format!("transactions/{}/classification",excessive["id"].as_str().unwrap()),json!({"transaction_type":"reimbursement","linked_transaction_id":expense["id"],"splits":[{"amount":"60.01","scope":"personal","transaction_type":"reimbursement","offset_expense":true}]}),Some("excess-offset"),Some(1)).await;
    assert_eq!(rejected.0,StatusCode::BAD_REQUEST,"{}",rejected.1);
}
#[tokio::test]
async fn classification_transfer_pair_card_payment_audit_and_undo() {
    let (c,_)=setup().await;let bank=c.account("Bank","bank").await;let card=c.account("Card","credit_card").await;
    let expense_category=c.category("Purchase","expense").await;let income_category=c.category("Incoming","income").await;
    c.transaction("expense","25.01",&card,&expense_category,"personal").await;
    let debit=c.transaction("expense","25.01",&bank,&expense_category,"personal").await;
    let credit=c.transaction("income","25.01",&card,&income_category,"personal").await;
    let saved=classify(&c,&debit,json!({"transaction_type":"transfer","linked_transaction_id":credit["id"]})).await;
    let summary=classified_summary(&c,"combined").await;
    assert_eq!(summary["income"],"0.00");assert_eq!(summary["net_spending"],"25.01");
    assert_eq!(summary["reconciliation"]["transfer_debits"],"25.01");assert_eq!(summary["reconciliation"]["transfer_credits"],"25.01");
    let undo=c.call("POST",&format!("transactions/{}/classification-undo",debit["id"].as_str().unwrap()),json!({}),Some("undo-transfer-pair"),saved["revision"].as_i64()).await;
    assert_eq!(undo.0,StatusCode::OK,"{}",undo.1);
    let summary=classified_summary(&c,"combined").await;assert_eq!(summary["income"],"25.01");assert_eq!(summary["net_spending"],"50.02");
    let history=c.call("GET",&format!("transactions/{}/revisions",debit["id"].as_str().unwrap()),json!({}),None,None).await.1;
    assert!(history["data"].as_array().unwrap().iter().any(|v|v["action"]=="classification_undo"));
}
#[tokio::test]
async fn category_reporting_does_not_suggest_types_or_require_reviews() {
    let (c,pool)=setup().await;let a=c.account("A","bank").await;let b=c.account("B","bank").await;let expense=c.category("Expense","expense").await;let income=c.category("Income","income").await;
    let mut purchase=transaction("expense","500.00",&a,&expense,"personal");
    purchase["description"]=json!("SIP broker investment loan salary refund");
    let debit=c.create("transactions",purchase).await;
    let credit=c.transaction("income","500.00",&b,&income,"personal").await;
    for tx in [&debit,&credit] {sqlx::query("UPDATE resources SET document=json_set(document,'$.classification.classification_source','system','$.classification.status','needs_review','$.classification.confidence_score',50) WHERE id=?").bind(tx["id"].as_str().unwrap()).execute(&pool).await.unwrap();}
    for amount in ["1.00","2.00","3.00","4.00","5.00","6.00"] {
        let t=c.transaction("expense",amount,&a,&expense,"personal").await;
        sqlx::query("UPDATE resources SET document=json_set(document,'$.classification.classification_source','system','$.classification.status','needs_review','$.classification.transaction_type','unknown','$.classification.confidence_score',30) WHERE id=?").bind(t["id"].as_str().unwrap()).execute(&pool).await.unwrap();
    }
    let review=c.call("GET","classification-reviews?from=2026-09-01&to=2026-10-01&scope=personal&currency=INR",json!({}),None,None).await;
    assert_eq!(review.0,StatusCode::OK,"{}",review.1);
    assert_eq!(review.1["pending_count"],0);
    assert!(review.1["data"].as_array().unwrap().is_empty());
    let investment=c.create("categories",json!({"name":"Investments","kind":"expense","tracking_type":"investment"})).await;
    let child=c.create("categories",json!({"name":"Monthly fund","kind":"expense","parent_id":investment["id"]})).await;
    c.transaction("expense","12.34",&a,&child,"personal").await;
    let summary=classified_summary(&c,"personal").await;
    assert_eq!(summary["actual_spending"],"521.00");
    assert_eq!(summary["earned_income"],"500.00");
    assert_eq!(summary["net_invested"],"12.34");
}
#[tokio::test]
async fn classification_filters_sort_all_rows_before_cursor_pagination() {
    let (c,_)=setup().await;let bank=c.account("Bank","bank").await;let food=c.category("Food","expense").await;
    for (amount,merchant) in [("100.00","Zed"),("2.00","Bee"),("10.00","Aye"),("2.00","Aye")] {let mut tx=transaction("expense",amount,&bank,&food,"family");tx["merchant"]=json!(merchant);c.create("transactions",tx).await;}
    let query="transactions?scope=family&transaction_type=expense&classification_status=confirmed&direction=debit&min_amount=2.00&max_amount=100.00&sort=amount&secondary_sort=merchant&limit=2";
    let first=c.call("GET",query,json!({}),None,None).await;assert_eq!(first.0,StatusCode::OK,"{}",first.1);assert_eq!(first.1["data"][0]["merchant"],"Aye");assert_eq!(first.1["data"][1]["merchant"],"Bee");
    let cursor=first.1["page"]["next_cursor"].as_str().unwrap();let next=c.call("GET",&format!("{query}&cursor={cursor}"),json!({}),None,None).await;assert_eq!(next.0,StatusCode::OK,"{}",next.1);assert_eq!(next.1["data"][0]["amount"],"10.00");assert_eq!(next.1["data"][1]["amount"],"100.00");
    assert_eq!(classified_summary(&c,"combined").await["net_spending"],"114.00");assert_eq!(classified_summary(&c,"family").await["net_spending"],"114.00");assert_eq!(classified_summary(&c,"personal").await["net_spending"],"0.00");
}
#[tokio::test]
async fn classification_bulk_preview_revision_approval_and_private_access() {
    let (c,_)=setup().await;let (other,_)=partner(&c).await;let bank=c.account("Private","bank").await;let food=c.category("Food","expense").await;
    let mut tx=transaction("expense","50.00",&bank,&food,"personal");tx["description"]=json!("Synthetic broker");let tx=c.create("transactions",tx).await;
    let preview=c.call("POST","classification-rules/preview",json!({"contains":"broker","transaction_type":"investment"}),Some("rule-preview"),None).await;
    assert_eq!(preview.0,StatusCode::OK,"{}",preview.1);assert_eq!(preview.1["data"].as_array().unwrap().len(),1);
    let denied=other.call("POST",&format!("transactions/{}/classification",tx["id"].as_str().unwrap()),json!({"transaction_type":"investment"}),Some("private-classify"),Some(1)).await;assert_eq!(denied.0,StatusCode::NOT_FOUND);
    let stale=c.call("POST","classification-rules/apply",json!({"contains":"broker","transaction_type":"investment","transactions":[{"id":tx["id"],"revision":99}]}),Some("stale-rule"),None).await;assert_eq!(stale.0,StatusCode::CONFLICT);
    let applied=c.call("POST","classification-rules/apply",json!({"contains":"broker","transaction_type":"investment","save_rule":true,"transactions":[{"id":tx["id"],"revision":1}]}),Some("apply-rule"),None).await;assert_eq!(applied.0,StatusCode::OK,"{}",applied.1);
    assert_eq!(classified_summary(&c,"personal").await["net_invested"],"50.00");
}

#[tokio::test]
async fn classification_migration_backs_up_legacy_database_without_changing_ledger() {
    let temporary=tempfile::tempdir().unwrap();let path=temporary.path().join("legacy.sqlite");let url=format!("sqlite://{}",path.display());
    let pool=connect(&url).await.unwrap();
    sqlx::query("INSERT INTO households(id,document) VALUES('h','{}')").execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO users(id,email,name,password_hash) VALUES('u','migration@example.test','Migration','unused')").execute(&pool).await.unwrap();
    let document=json!({"id":"tx","event_type":"expense","amount":"10.01","currency":"INR","effective_date":"2026-09-15","movements":[{"account_id":"a","amount":"-10.01"}],"allocations":[{"amount":"10.01","scope":"personal"}],"source_refs":[{"file_id":"original-statement"}]});
    sqlx::query("INSERT INTO resources(id,household_id,owner_id,kind,document,created_at) VALUES('tx','h','u','transactions',?,'2026-09-15')").bind(document.to_string()).execute(&pool).await.unwrap();
    sqlx::query("DROP INDEX classification_review").execute(&pool).await.unwrap();sqlx::query("DELETE FROM _sqlx_migrations WHERE version=15").execute(&pool).await.unwrap();pool.close().await;
    let pool=connect(&url).await.unwrap();let migrated:String=sqlx::query_scalar("SELECT document FROM resources WHERE id='tx'").fetch_one(&pool).await.unwrap();let migrated:Value=serde_json::from_str(&migrated).unwrap();
    assert_eq!(migrated["movements"],document["movements"]);assert_eq!(migrated["allocations"],document["allocations"]);assert_eq!(migrated["source_refs"],document["source_refs"]);assert_eq!(migrated["classification"]["status"],"needs_review");
    let backups:Vec<_>=std::fs::read_dir(temporary.path()).unwrap().filter_map(|v|v.ok()).filter(|v|v.file_name().to_string_lossy().contains("before-classification")).collect();assert_eq!(backups.len(),1);
    let backup=sqlx::SqlitePool::connect(&format!("sqlite://{}",backups[0].path().display())).await.unwrap();let original:String=sqlx::query_scalar("SELECT document FROM resources WHERE id='tx'").fetch_one(&backup).await.unwrap();assert_eq!(serde_json::from_str::<Value>(&original).unwrap(),document);backup.close().await;pool.close().await;
    let pool=connect(&url).await.unwrap();assert_eq!(std::fs::read_dir(temporary.path()).unwrap().filter_map(|v|v.ok()).filter(|v|v.file_name().to_string_lossy().contains("before-classification")).count(),1);pool.close().await;
}

#[tokio::test]
async fn classification_investment_link_and_budget_consumers_share_split_amounts() {
    let (c,_)=setup().await;let bank=c.account("Bank","bank").await;let food=c.category("Food","expense").await;
    let budget=c.create("budgets",json!({"month":"2026-09","scope":"personal","currency":"INR","expected_income":"1000.00","lines":[{"category_id":food["id"],"amount":"25.00"}]})).await;
    let holding=c.create("investments",json!({"name":"Fund","type":"investment","currency":"INR"})).await;
    let tx=c.transaction("expense","100.03",&bank,&food,"personal").await;
    classify(&c,&tx,json!({"transaction_type":"expense","investment_id":holding["id"],"splits":[{"transaction_type":"expense","amount":"30.01","category_id":food["id"],"scope":"personal"},{"transaction_type":"investment","amount":"70.02","scope":"personal"}]})).await;
    let summary=classified_summary(&c,"personal").await;assert_eq!(summary["net_spending"],"30.01");assert_eq!(summary["net_invested"],"70.02");
    let root=format!("budgets/{}",budget["id"].as_str().unwrap());
    for endpoint in ["tracking","people","matrix","forecast","allocations"] {
        let response=c.call("GET",&format!("{root}/{endpoint}"),json!({}),None,None).await;assert_eq!(response.0,StatusCode::OK,"{}",response.1);
        match endpoint {"tracking"=>{assert_eq!(response.1["data"][0]["actual"],"30.01");assert!(response.1["data"][0]["utilization"].as_f64().unwrap()>1.0);},"matrix"|"people"=>assert_eq!(response.1["total_spent"],"30.01"),"allocations"=>assert_eq!(response.1["data"][0]["amount"],"30.01"),_=>{}}
    }
    let read=c.call("GET",&format!("investments/{}",holding["id"].as_str().unwrap()),json!({}),None,None).await.1;
    assert_eq!(read["records"][0]["contribution"],"70.02");
    let report=c.call("GET","investments/report?month=2026-09&scope=personal&currency=INR",json!({}),None,None).await.1;assert_eq!(report["net_invested"],"70.02");
}
#[tokio::test]
async fn category_reporting_is_identical_across_month_filters_and_detail_reads() {
    let (c,pool)=setup().await;let a=c.account("A","bank").await;let b=c.account("B","bank").await;let food=c.category("Food","expense").await;let income=c.category("Income","income").await;
    let mut debit=transaction("expense","50.00",&a,&food,"personal");debit["effective_date"]=json!("2026-09-30");let debit=c.create("transactions",debit).await;
    let mut credit=transaction("income","50",&b,&income,"personal");credit["effective_date"]=json!("2026-10-01");let credit=c.create("transactions",credit).await;
    for tx in [&debit,&credit] {sqlx::query("UPDATE resources SET document=json_set(document,'$.classification.classification_source','system','$.classification.status','needs_review','$.classification.confidence_score',50) WHERE id=?").bind(tx["id"].as_str().unwrap()).execute(&pool).await.unwrap();}
    let detail=c.call("GET",&format!("transactions/{}",debit["id"].as_str().unwrap()),json!({}),None,None).await.1;
    let month=c.call("GET","transactions?from=2026-09-01&to=2026-10-01",json!({}),None,None).await.1;
    assert_eq!(month["data"][0]["classification"],detail["classification"]);assert_eq!(detail["classification"]["transaction_type"],"expense");assert_eq!(detail["classification"]["status"],"confirmed");assert!(detail["classification"]["suggested_link_id"].is_null());
}

#[tokio::test]
async fn classification_offsets_follow_original_categories_members_and_scope() {
    let (c,_)=setup().await;let bank=c.account("Bank","bank").await;let food=c.category("Food","expense").await;let rent=c.category("Rent","expense").await;let earnings=c.category("Income","income").await;
    let expense=c.transaction("expense","100.00",&bank,&food,"family").await;
    let expense=classify(&c,&expense,json!({"transaction_type":"expense","splits":[{"transaction_type":"expense","scope":"family","category_id":food["id"],"amount":"40.00"},{"transaction_type":"expense","scope":"family","category_id":rent["id"],"amount":"60.00"}]})).await;
    let reimbursement=c.transaction("income","100.00",&bank,&earnings,"family").await;
    classify(&c,&reimbursement,json!({"transaction_type":"reimbursement","linked_transaction_id":expense["id"],"splits":[{"transaction_type":"reimbursement","scope":"family","category_id":food["id"],"amount":"40.00","offset_expense":true},{"transaction_type":"reimbursement","scope":"family","category_id":rent["id"],"amount":"60.00","offset_expense":true}]})).await;
    assert_eq!(classified_summary(&c,"family").await["net_spending"],"0.00");assert_eq!(classified_summary(&c,"personal").await["net_spending"],"0.00");
    let incorrect=c.call("PATCH",&format!("transactions/{}",expense["id"].as_str().unwrap()),json!({"allocations":[{"transaction_type":"expense","scope":"family","category_id":rent["id"],"amount":"100.00"}]}),None,expense["revision"].as_i64()).await;
    assert_eq!(incorrect.0,StatusCode::CONFLICT,"{}",incorrect.1);
    let deleted=c.call("DELETE",&format!("transactions/{}",expense["id"].as_str().unwrap()),json!({"reason":"Test linked expense protection"}),None,expense["revision"].as_i64()).await;assert_eq!(deleted.0,StatusCode::CONFLICT,"{}",deleted.1);
}

#[tokio::test]
async fn investment_transaction_filter_includes_each_visible_family_member_and_legacy_allocations() {
    let (owner, _) = setup().await;
    let (member, _) = partner(&owner).await;
    let member_id=member.call("GET","me",json!({}),None,None).await.1["user"]["id"].clone();
    let own_bank=owner.create("accounts",json!({"name":"Owner shared bank","subtype":"bank","currency":"INR","visibility":"shared"})).await;
    let member_bank=member.create("accounts",json!({"name":"Member shared bank","subtype":"bank","currency":"INR","visibility":"shared"})).await;
    let category=owner.create("categories",json!({"name":"Investment contributions","kind":"expense","tracking_type":"investment","visibility":"shared"})).await;
    let food=owner.category("Food","expense").await;
    let own=owner.transaction("expense","100.00",&own_bank,&category,"family").await;
    let theirs=member.transaction("expense","200.00",&member_bank,&category,"family").await;
    owner.transaction("expense","999.00",&own_bank,&food,"family").await;
    let private_bank=member.account("Private bank","bank").await;
    let hidden=member.transaction("expense","50.00",&private_bank,&category,"family").await;
    let holding=owner.create("investments",json!({"name":"Shared holding","type":"investment","currency":"INR","visibility":"shared"})).await;
    let funded=owner.call("PUT",&format!("investments/{}/months/2026-09",holding["id"].as_str().unwrap()),json!({"contribution":"300.00","withdrawal":"0","account_id":own_bank["id"],"transaction_date":"2026-09-15"}),None,Some(1)).await;
    assert_eq!(funded.0,StatusCode::OK,"{}",funded.1);
    for scope in ["family","combined"] {
        let result=owner.call("GET",&format!("transactions?scope={scope}&transaction_type=investment"),json!({}),None,None).await;
        assert_eq!(result.0,StatusCode::OK,"{}",result.1);
        let rows=result.1["data"].as_array().unwrap();assert_eq!(rows.len(),3,"{}",result.1);
        assert!(rows.iter().any(|v|v["id"]==own["id"]));assert!(rows.iter().any(|v|v["id"]==theirs["id"]));assert!(rows.iter().any(|v|v["event_type"]=="investment"));assert!(!rows.iter().any(|v|v["id"]==hidden["id"]));
    }
    let theirs_only=owner.call("GET",&format!("transactions?scope=family&transaction_type=investment&member_id={}",member_id.as_str().unwrap()),json!({}),None,None).await;
    assert_eq!(theirs_only.0,StatusCode::OK,"{}",theirs_only.1);assert_eq!(theirs_only.1["data"].as_array().unwrap().len(),1);assert_eq!(theirs_only.1["data"][0]["id"],theirs["id"]);
    let raw=owner.call("GET","transactions?scope=family&event_type=investment",json!({}),None,None).await;
    assert_eq!(raw.1["data"].as_array().unwrap().len(),1); // The legacy selector was requesting only this ledger event.
}

#[tokio::test]
async fn paid_on_behalf_laptop_cross_month_reimbursement_preserves_movements_and_card_settlement() {
    let (c,_)=setup().await;let bank=c.account("Bank","bank").await;let card=c.account("Card","credit_card").await;let purchase=c.category("Laptop","expense").await;let salary=c.category("Income","income").await;
    let expense=c.transaction("expense","141766.00",&card,&purchase,"personal").await;
    let classified=classify(&c,&expense,json!({"transaction_type":"paid_on_behalf","person":"Alex","paid_on_behalf_amount":"141766.00","receivable_description":"Laptop for Alex"})).await;
    assert_eq!(classified["movements"],expense["movements"]);assert_eq!(classified["amount"],expense["amount"]);
    let id=classified["classification"]["receivable_id"].as_str().unwrap();
    let mut credit=transaction("income","141766.00",&bank,&salary,"personal");credit["effective_date"]=json!("2026-10-20");credit["description"]=json!("Alex laptop reimbursement");let credit=c.create("transactions",credit).await;
    let candidates=c.call("GET",&format!("settle-ups/{id}/reimbursement-candidates"),json!({}),None,None).await;
    assert_eq!(candidates.0,StatusCode::OK,"{}",candidates.1);assert_eq!(candidates.1["data"][0]["id"],credit["id"]);assert_eq!(candidates.1["data"][0]["suggested"],true);
    let linked=c.call("POST",&format!("settle-ups/{id}/repayments"),json!({"amount":"141766.00","transaction_id":credit["id"]}),Some("link-laptop-repayment"),Some(1)).await;
    assert_eq!(linked.0,StatusCode::OK,"{}",linked.1);assert_eq!(linked.1["remaining"],"0.00");assert_eq!(linked.1["status"],"settled");
    c.create("transactions",json!({"event_type":"transfer","amount":"141766.00","currency":"INR","effective_date":"2026-10-21","description":"Card bill payment","allocations":[],"movements":[{"account_id":bank["id"],"amount":"-141766.00"},{"account_id":card["id"],"amount":"141766.00"}]})).await;
    let summary=c.call("GET","analytics/summary?from=2026-09-01&to=2026-11-01&scope=combined",json!({}),None,None).await.1;
    assert_eq!(summary["income"],"0.00");assert_eq!(summary["net_spending"],"0.00");
    let saved_credit=c.call("GET",&format!("transactions/{}",credit["id"].as_str().unwrap()),json!({}),None,None).await.1;assert_eq!(saved_credit["movements"],credit["movements"]);assert_eq!(saved_credit["classification"]["transaction_type"],"reimbursement");
    let payment=linked.1["repayments"][0]["id"].as_str().unwrap();
    let unlinked=c.call("DELETE",&format!("settle-ups/{id}/repayments/{payment}"),json!({}),None,Some(2)).await;assert_eq!(unlinked.0,StatusCode::NO_CONTENT,"{}",unlinked.1);
    let obligation=c.call("GET",&format!("settle-ups/{id}"),json!({}),None,None).await.1;assert_eq!(obligation["remaining"],"141766.00");assert_eq!(obligation["repayments"][0]["reversed"],true);
    let summary=c.call("GET","analytics/summary?from=2026-09-01&to=2026-11-01&scope=combined",json!({}),None,None).await.1;assert_eq!(summary["income"],"0.00");assert_eq!(summary["net_spending"],"0.00");
    let reversed=c.call("POST",&format!("settle-ups/{id}/reverse"),json!({}),Some("reverse-laptop-receivable"),Some(3)).await;assert_eq!(reversed.0,StatusCode::OK,"{}",reversed.1);assert_eq!(reversed.1["status"],"reversed");
    assert_eq!(classified_summary(&c,"personal").await["net_spending"],"141766.00");
}
#[tokio::test]
async fn paid_on_behalf_partial_reimbursements_share_credit_capacity_and_block_unsafe_edits() {
    let (c,_)=setup().await;let bank=c.account("Bank","bank").await;let expense_category=c.category("Purchase","expense").await;let income_category=c.category("Income","income").await;
    let original=c.transaction("expense","100.03",&bank,&expense_category,"family").await;
    let paid=classify(&c,&original,json!({"transaction_type":"paid_on_behalf","person":"Alex","paid_on_behalf_amount":"70.02"})).await;
    let id=paid["classification"]["receivable_id"].as_str().unwrap();
    assert_eq!(classified_summary(&c,"family").await["net_spending"],"30.01");
    let second=c.transaction("expense","100.00",&bank,&expense_category,"family").await;
    let second=classify(&c,&second,json!({"transaction_type":"paid_on_behalf","person":"Sam","paid_on_behalf_amount":"100.00"})).await;
    let id2=second["classification"]["receivable_id"].as_str().unwrap();
    let credit=c.transaction("income","100.00",&bank,&income_category,"family").await;
    let first=c.call("POST",&format!("settle-ups/{id}/repayments"),json!({"amount":"50.00","transaction_id":credit["id"]}),Some("partial-first"),Some(1)).await;assert_eq!(first.0,StatusCode::OK,"{}",first.1);assert_eq!(first.1["remaining"],"20.02");
    let over=c.call("POST",&format!("settle-ups/{id2}/repayments"),json!({"amount":"60.00","transaction_id":credit["id"]}),Some("over-capacity"),Some(1)).await;assert_eq!(over.0,StatusCode::BAD_REQUEST,"{}",over.1);
    let other=c.call("POST",&format!("settle-ups/{id2}/repayments"),json!({"amount":"50.00","transaction_id":credit["id"]}),Some("partial-second"),Some(1)).await;assert_eq!(other.0,StatusCode::OK,"{}",other.1);assert_eq!(other.1["remaining"],"50.00");
    let more=c.transaction("income","20.02",&bank,&income_category,"family").await;
    let settled=c.call("POST",&format!("settle-ups/{id}/repayments"),json!({"amount":"20.02","transaction_id":more["id"]}),Some("settle-remainder"),Some(2)).await;assert_eq!(settled.0,StatusCode::OK,"{}",settled.1);assert_eq!(settled.1["status"],"settled");
    let duplicate=classify(&c,&paid,json!({"transaction_type":"paid_on_behalf","person":"Alex","paid_on_behalf_amount":"70.02"})).await;assert_eq!(duplicate["classification"]["receivable_id"],paid["classification"]["receivable_id"]);
    let edit=c.call("POST",&format!("transactions/{}/classification",paid["id"].as_str().unwrap()),json!({"transaction_type":"expense"}),Some("unsafe-paid-edit"),duplicate["revision"].as_i64()).await;assert_eq!(edit.0,StatusCode::CONFLICT,"{}",edit.1);
    let credit_now=c.call("GET",&format!("transactions/{}",credit["id"].as_str().unwrap()),json!({}),None,None).await.1;
    let undo=c.call("POST",&format!("transactions/{}/classification",credit["id"].as_str().unwrap()),json!({"transaction_type":"income"}),Some("unsafe-credit-edit"),credit_now["revision"].as_i64()).await;assert_eq!(undo.0,StatusCode::CONFLICT,"{}",undo.1);
    assert_eq!(classified_summary(&c,"family").await["income"],"0.00");assert_eq!(classified_summary(&c,"family").await["net_spending"],"30.01");
}

#[tokio::test]
async fn paid_on_behalf_batch_is_atomic_and_reversal_releases_shared_credit_capacity() {
    let (c,_)=setup().await;
    set_family_controls(&c,true).await;let (other,_)=partner(&c).await;
    let bank=c.create("accounts",json!({"name":"Shared bank","subtype":"bank","currency":"INR","visibility":"shared"})).await;
    let food=c.create("categories",json!({"name":"Purchases","kind":"expense","visibility":"shared"})).await;
    let income=c.create("categories",json!({"name":"Incoming","kind":"income","visibility":"shared"})).await;
    let purchase=c.transaction("expense","100.00",&bank,&food,"family").await;
    for value in ["0","-1","100.01"] {
        let result=c.call("POST",&format!("transactions/{}/classification",purchase["id"].as_str().unwrap()),json!({"transaction_type":"paid_on_behalf","person":"Alex","paid_on_behalf_amount":value}),Some(&format!("invalid-{value}")),Some(1)).await;
        assert_eq!(result.0,StatusCode::BAD_REQUEST,"{}",result.1);
    }
    let purchase=classify(&c,&purchase,json!({"transaction_type":"paid_on_behalf","person":"Alex","paid_on_behalf_amount":"100.00"})).await;
    let receivable=purchase["classification"]["receivable_id"].as_str().unwrap();
    let mut credit1=transaction("income","60.00",&bank,&income,"family");credit1["effective_date"]=json!("2026-08-01");let credit1=c.create("transactions",credit1).await;
    let mut credit2=transaction("income","40.00",&bank,&income,"family");credit2["effective_date"]=json!("2026-12-01");let credit2=c.create("transactions",credit2).await;
    let batch=c.call("POST",&format!("settle-ups/{receivable}/repayments"),json!({"matches":[{"transaction_id":credit1["id"],"amount":"60.00"},{"transaction_id":credit2["id"],"amount":"40.01"}]}),Some("invalid-batch"),Some(1)).await;
    assert_eq!(batch.0,StatusCode::BAD_REQUEST,"{}",batch.1);
    let unchanged=c.call("GET",&format!("settle-ups/{receivable}"),json!({}),None,None).await.1;
    assert_eq!(unchanged["revision"],1);assert_eq!(unchanged["repayments"],json!([]));
    let untouched=c.call("GET",&format!("transactions/{}",credit1["id"].as_str().unwrap()),json!({}),None,None).await.1;
    assert_eq!(untouched["revision"],credit1["revision"]);assert_eq!(untouched["allocations"],credit1["allocations"]);
    let batch=c.call("POST",&format!("settle-ups/{receivable}/repayments"),json!({"matches":[{"transaction_id":credit1["id"],"amount":"60.00"},{"transaction_id":credit2["id"],"amount":"40.00"}]}),Some("valid-batch"),Some(1)).await;
    assert_eq!(batch.0,StatusCode::OK,"{}",batch.1);assert_eq!(batch.1["remaining"],"0.00");assert_eq!(batch.1["repayments"].as_array().unwrap().len(),2);
    let theirs=other.transaction("expense","60.00",&bank,&food,"family").await;
    let theirs=classify(&other,&theirs,json!({"transaction_type":"paid_on_behalf","person":"Sam","paid_on_behalf_amount":"60.00"})).await;
    let their_id=theirs["classification"]["receivable_id"].as_str().unwrap();
    let duplicate_split=other.call("POST","settle-ups/splits",json!({"description":"Duplicate purchase split","date":"2026-09-15","currency":"INR","total":"100.00","my_share":"0.00","transaction_id":purchase["id"],"shares":[{"person":"Duplicate","amount":"100.00"}]}),Some("duplicate-shared-source"),None).await;
    assert_eq!(duplicate_split.0,StatusCode::CONFLICT,"{}",duplicate_split.1);

    let denied=other.call("GET",&format!("settle-ups/{receivable}"),json!({}),None,None).await;
    assert_eq!(denied.0,StatusCode::NOT_FOUND);
    let over=other.call("POST",&format!("settle-ups/{their_id}/repayments"),json!({"transaction_id":credit1["id"],"amount":"0.01"}),Some("shared-over"),Some(1)).await;
    assert_eq!(over.0,StatusCode::BAD_REQUEST,"{}",over.1);
    let reversed=c.call("POST",&format!("settle-ups/{receivable}/reverse"),json!({}),Some("reverse-active-batch"),batch.1["revision"].as_i64()).await;
    assert_eq!(reversed.0,StatusCode::OK,"{}",reversed.1);assert!(reversed.1["repayments"].as_array().unwrap().iter().all(|v|v["reversed"]==true));
    let reused=other.call("POST",&format!("settle-ups/{their_id}/repayments"),json!({"transaction_id":credit1["id"],"amount":"60.00"}),Some("shared-reuse"),Some(1)).await;
    assert_eq!(reused.0,StatusCode::OK,"{}",reused.1);assert_eq!(reused.1["status"],"settled");
    let summary=c.call("GET","analytics/summary?from=2026-08-01&to=2027-01-01&scope=family",json!({}),None,None).await.1;
    assert_eq!(summary["income"],"0.00");assert_eq!(summary["net_spending"],"100.00");
}

#[tokio::test]
async fn income_member_attribution_credits_the_earner_and_preserves_the_recorder() {
    let (owner, _) = setup().await;
    let (member, _) = partner(&owner).await;
    let owner_id=owner.call("GET","me",json!({}),None,None).await.1["user"]["id"].clone();
    let member_id=member.call("GET","me",json!({}),None,None).await.1["user"]["id"].clone();
    let bank=owner.create("accounts",json!({"name":"Salary account","subtype":"bank","currency":"INR","visibility":"shared","opening_balance":{"amount":"0.00","as_of":"2026-09-01T00:00:00+05:30"}})).await;
    let salary=owner.create("categories",json!({"name":"Salary","kind":"income","visibility":"shared"})).await;
    let mut body=transaction("income","50000.00",&bank,&salary,"family");
    body["allocations"][0]["member_id"]=member_id.clone();
    let saved=owner.create("transactions",body).await;
    assert_eq!(saved["entered_by"],owner_id);
    assert_eq!(saved["allocations"][0]["member_id"],member_id);
    let report_path="analytics/household?from=2026-09-01&to=2026-10-01&currency=INR";
    for viewer in [&owner,&member] {
        let report=viewer.call("GET",report_path,json!({}),None,None).await;
        assert_eq!(report.0,StatusCode::OK,"{}",report.1);
        let rows=report.1["data"].as_array().unwrap();
        assert_eq!(rows.iter().find(|r|r["id"]==member_id).unwrap()["income"],"50000.00");
        assert_eq!(rows.iter().find(|r|r["id"]==owner_id).unwrap()["income"],"0.00");
    }
    let summary=owner.call("GET",&format!("analytics/summary?from=2026-09-01&to=2026-10-01&scope=family&currency=INR&member_id={}",member_id.as_str().unwrap()),json!({}),None,None).await;
    assert_eq!(summary.1["income"],"50000.00");
    let before=owner.call("GET",&format!("accounts/{}",bank["id"].as_str().unwrap()),json!({}),None,None).await.1;
    let mut allocations=saved["allocations"].clone();allocations[0]["member_id"]=owner_id.clone();
    let updated=owner.call("PATCH",&format!("transactions/{}",saved["id"].as_str().unwrap()),json!({"allocations":allocations}),None,saved["revision"].as_i64()).await;
    assert_eq!(updated.0,StatusCode::OK,"{}",updated.1);
    assert_eq!(updated.1["entered_by"],owner_id);
    assert_eq!(updated.1["movements"],saved["movements"]);
    let report=owner.call("GET",report_path,json!({}),None,None).await.1;
    assert_eq!(report["data"].as_array().unwrap().iter().find(|r|r["id"]==owner_id).unwrap()["income"],"50000.00");
    assert_eq!(report["data"].as_array().unwrap().iter().find(|r|r["id"]==member_id).unwrap()["income"],"0.00");
    let after=owner.call("GET",&format!("accounts/{}",bank["id"].as_str().unwrap()),json!({}),None,None).await.1;
    assert_eq!(after["balance"]["amount"],before["balance"]["amount"]);
}

#[tokio::test]
async fn income_member_attribution_validates_household_membership_and_personal_scope() {
    let (owner,pool)=setup().await;
    let (member,_)=partner(&owner).await;
    let member_id=member.call("GET","me",json!({}),None,None).await.1["user"]["id"].clone();
    let bank=owner.create("accounts",json!({"name":"Shared income","subtype":"bank","currency":"INR","visibility":"shared"})).await;
    let salary=owner.create("categories",json!({"name":"Salary","kind":"income","visibility":"shared"})).await;
    for (who,scope) in [(json!("not-a-household-member"),"family"),(json!(123),"family"),(member_id.clone(),"personal")] {
        let mut body=transaction("income","100.00",&bank,&salary,scope);body["allocations"][0]["member_id"]=who;
        let result=owner.call("POST","transactions",body,Some(&uuid::Uuid::new_v4().to_string()),None).await;
        assert_eq!(result.0,StatusCode::BAD_REQUEST,"{}",result.1);
    }
    sqlx::query("UPDATE memberships SET active=0 WHERE user_id=?").bind(member_id.as_str().unwrap()).execute(&pool).await.unwrap();
    let mut body=transaction("income","100.00",&bank,&salary,"family");body["allocations"][0]["member_id"]=member_id;
    let result=owner.call("POST","transactions",body,Some("inactive-income-member"),None).await;
    assert_eq!(result.0,StatusCode::BAD_REQUEST,"{}",result.1);
}

#[tokio::test]
async fn cash_surplus_widget_uses_payment_dates_investments_remaining_debt_and_access() {
    let (owner, _) = setup().await;
    let (other, _) = partner(&owner).await;
    let anonymous=Client{app:owner.app.clone(),cookie:String::new(),csrf:String::new()};
    let path="widgets/cash-surplus?month=2020-01";
    assert_eq!(anonymous.call("GET",path,json!({}),None,None).await.0,StatusCode::NOT_FOUND);
    let me=owner.call("GET","me",json!({}),None,None).await.1;
    owner.call("PATCH","settings/widgets",json!({"enabled":true,"user_id":me["user"]["id"]}),None,Some(0)).await;
    assert_eq!(anonymous.call("GET",path,json!({}),None,None).await.0,StatusCode::NOT_FOUND,"Account exposure must also be enabled");
    let enabled=owner.call("PATCH","settings/widgets",json!({"enabled":true,"user_id":me["user"]["id"],"accounts_enabled":true}),None,Some(1)).await;
    assert_eq!(enabled.0,StatusCode::OK);
    assert_eq!(anonymous.call("GET","widgets/cash-surplus?scope=family",json!({}),None,None).await.0,StatusCode::FORBIDDEN);
    let bank=owner.create("accounts",json!({"name":"Widget bank","subtype":"bank","currency":"INR","visibility":"private"})).await;
    let second=owner.account("Other bank","bank").await;
    let card=owner.create("accounts",json!({"name":"Card with old debt","subtype":"credit_card","currency":"INR","opening_balance":{"amount":"5000.00","as_of":"2020-01-01T00:00:00+05:30"}})).await;
    owner.create("accounts",json!({"name":"Credit balance","subtype":"credit_card","currency":"INR","opening_balance":{"amount":"-400.00","as_of":"2020-01-01T00:00:00+05:30"}})).await;
    owner.account("Missing anchor","credit_card").await;
    other.create("accounts",json!({"name":"Other member private card","subtype":"credit_card","currency":"INR","visibility":"private","opening_balance":{"amount":"9000.00","as_of":"2020-01-01T00:00:00+05:30"}})).await;
    let food=owner.category("Consumption","expense").await;
    let salary=owner.category("Income","income").await;
    let investment=owner.create("categories",json!({"name":"Investments","kind":"expense","tracking_type":"investment"})).await;
    for (kind,amount,account,category) in [("income","10000.00",&bank,&salary),("expense","2000.00",&bank,&food),("expense","3000.00",&card,&food),("refund","500.00",&card,&food),("expense","1200.00",&bank,&investment),("refund","200.00",&bank,&investment)] {
        let mut tx=transaction(kind,amount,account,category,"personal");tx["effective_date"]=json!("2020-01-05");owner.create("transactions",tx).await;
    }
    for (destination,amount,date) in [(&card,"1500.00","2020-01-05"),(&second,"100.00","2020-01-05"),(&card,"1000.00","2020-02-05")] {
        owner.create("transactions",json!({"event_type":"transfer","amount":amount,"currency":"INR","effective_date":date,"movements":[{"account_id":bank["id"],"amount":format!("-{amount}")},{"account_id":destination["id"],"amount":amount}],"allocations":[]})).await;
    }
    let voided=owner.create("transactions",{let mut v=transaction("expense","999.00",&bank,&food,"personal");v["effective_date"]=json!("2020-01-05");v}).await;
    owner.call("DELETE",&format!("transactions/{}",voided["id"].as_str().unwrap()),json!({"reason":"Widget exclusion"}),None,voided["revision"].as_i64()).await;
    let mut future_tx=transaction("income","9999.00",&bank,&salary,"personal");future_tx["effective_date"]=json!("2050-01-05");owner.create("transactions",future_tx).await;
    let response=anonymous.call("GET",path,json!({}),None,None).await;
    assert_eq!(response.0,StatusCode::OK,"{}",response.1);
    assert_eq!(response.1["summary"],json!({"cash_received":"10200.00","bank_cash_paid":"2000.00","cc_bills_paid":"1500.00","investments_paid":"1200.00","cash_surplus":"5500.00","expenses_this_month":"4500.00","credit_card_expenses_this_month":"2500.00","cc_to_pay_next_month":"5000.00"}));
    assert_eq!(response.1["transaction_counts"]["cash_movements"],5);
    assert_eq!(response.1["transaction_counts"]["cc_payments"],1);
    assert_eq!(response.1["repayment_plan"]["month"],"2020-02");
    assert_eq!(response.1["repayment_plan"]["unknown_card_count"],1);
    assert_eq!(response.1["repayment_plan"]["complete"],false);
    assert!(!response.1.to_string().contains("Other member private card"));
    let next=anonymous.call("GET","widgets/cash-surplus?month=2020-02",json!({}),None,None).await;
    assert_eq!(next.1["summary"]["cash_surplus"],"-1000.00");
    assert_eq!(next.1["summary"]["cc_bills_paid"],"1000.00");
    let future=anonymous.call("GET","widgets/cash-surplus?month=2050-01",json!({}),None,None).await;
    assert_eq!(future.1["summary"]["cash_surplus"],"0.00");
    for query in ["month=bad","month=2020-13","scope=nope","currency=BAD","account_id=hidden","user_id=other"] {
        assert_eq!(anonymous.call("GET",&format!("widgets/cash-surplus?{query}"),json!({}),None,None).await.0,StatusCode::BAD_REQUEST,"{query}");
    }
    owner.call("PATCH","settings/widgets",json!({"enabled":true,"user_id":me["user"]["id"],"accounts_enabled":true,"family_enabled":true}),None,Some(2)).await;
    let family=anonymous.call("GET","widgets/cash-surplus?month=2020-01&scope=family",json!({}),None,None).await;
    assert_eq!(family.0,StatusCode::OK);
    assert_eq!(family.1["summary"]["cash_surplus"],"0.00");
    assert_eq!(family.1["summary"]["cc_to_pay_next_month"],"5000.00","Repayment plan follows accessible accounts independently of report scope");
    owner.call("PATCH","settings/widgets",json!({"enabled":false}),None,Some(3)).await;
    assert_eq!(anonymous.call("GET",path,json!({}),None,None).await.0,StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn cash_surplus_widget_requires_live_selected_member_and_explicit_exposure() {
    let (owner,pool)=setup().await;
    let (other,_)=partner(&owner).await;
    let me=other.call("GET","me",json!({}),None,None).await.1;
    let anonymous=Client{app:owner.app.clone(),cookie:String::new(),csrf:String::new()};
    let enabled=owner.call("PATCH","settings/widgets",json!({"enabled":true,"user_id":me["user"]["id"],"accounts_enabled":true}),None,Some(0)).await;
    assert_eq!(enabled.0,StatusCode::OK);
    let empty=anonymous.call("GET","widgets/cash-surplus",json!({}),None,None).await;
    assert_eq!(empty.0,StatusCode::OK);
    assert_eq!(empty.1["summary"]["cc_to_pay_next_month"],"0.00");
    assert_eq!(empty.1["repayment_plan"]["complete"],true);
    other.account("Unanchored card","credit_card").await;
    let unknown=anonymous.call("GET","widgets/cash-surplus",json!({}),None,None).await;
    assert!(unknown.1["summary"]["cc_to_pay_next_month"].is_null());
    assert_eq!(unknown.1["repayment_plan"]["unknown_card_count"],1);
    assert_eq!(anonymous.call("POST","widgets/cash-surplus",json!({}),None,None).await.0,StatusCode::NOT_FOUND);
    sqlx::query("UPDATE memberships SET active=0 WHERE household_id=? AND user_id=?").bind(me["household"]["id"].as_str().unwrap()).bind(me["user"]["id"].as_str().unwrap()).execute(&pool).await.unwrap();
    let revoked=anonymous.call("GET","widgets/cash-surplus",json!({}),None,None).await;
    assert_eq!(revoked.0,StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(revoked.1["error"]["code"],"widget_unavailable");
}

#[tokio::test]
async fn emi_terms_are_reachable_and_persist_through_http() {
    let (client, _) = setup().await;
    let initial = client.call("GET", "emi-terms", json!({}), None, None).await;
    assert_eq!(initial.0, StatusCode::OK, "{}", initial.1);
    assert_eq!(initial.1["data"], json!([]));
    let category = client.create("categories", json!({"name":"Loan EMI","kind":"expense","tracking_type":"emi"})).await;
    let path = format!("emi-terms/{}", category["id"].as_str().unwrap());
    let terms = json!({"principal":"100000.00","annual_rate":"10","monthly_payment":"5000.00","start_date":"2026-01-05","currency":"INR"});
    let saved = client.call("PUT", &path, terms.clone(), None, None).await;
    assert_eq!(saved.0, StatusCode::OK, "{}", saved.1);
    assert_eq!(saved.1["category_id"], category["id"]);
    let listed = client.call("GET", "emi-terms", json!({}), None, None).await;
    assert_eq!(listed.0, StatusCode::OK, "{}", listed.1);
    assert_eq!(listed.1["data"][0]["principal"], terms["principal"]);
    let mut confirmed = terms.clone(); confirmed["confirmed_paid_months"] = json!(["2026-01", "2026-02"]);
    let updated = client.call("PUT", &path, confirmed, None, None).await;
    assert_eq!(updated.0, StatusCode::OK, "{}", updated.1);
    let preserved = client.call("PUT", &path, terms.clone(), None, None).await;
    assert_eq!(preserved.1["confirmed_paid_months"], json!(["2026-01", "2026-02"]));
    let mut bad_month = terms.clone(); bad_month["confirmed_paid_months"] = json!(["2026-13"]);
    assert_eq!(client.call("PUT", &path, bad_month, None, None).await.0, StatusCode::BAD_REQUEST);
    let mut duplicate = terms.clone(); duplicate["confirmed_paid_months"] = json!(["2026-01", "2026-01"]);
    assert_eq!(client.call("PUT", &path, duplicate, None, None).await.0, StatusCode::BAD_REQUEST);
    let invalid = client.call("PUT", &path, json!({"principal":"100000.00","annual_rate":"10","monthly_payment":"100.00","start_date":"2026-01-05","currency":"INR"}), None, None).await;
    assert_eq!(invalid.0, StatusCode::BAD_REQUEST);
    assert_eq!(client.call("GET", "recurring-transactions", json!({}), None, None).await.0, StatusCode::OK);
}

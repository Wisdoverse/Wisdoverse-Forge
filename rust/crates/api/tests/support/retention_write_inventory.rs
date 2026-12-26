use super::repository_scope_inventory::{module_fixture, refresh_fixture_module, verify};

const MODULE: &str = "retention.rs";
const SOURCE: &str = include_str!("../../src/repositories/retention.rs");

#[test]
fn retention_repository_writes_match_reviewed_inventory() {
    let (sources, inventory) = module_fixture(MODULE, SOURCE);
    verify(&sources, &inventory).unwrap();
}

#[test]
fn retention_inventory_detects_source_and_inventory_drift() {
    let (mut sources, inventory) = module_fixture(MODULE, SOURCE);
    let changed = SOURCE.replacen(".bind(days)", ".bind((days))", 1);
    assert_ne!(changed, SOURCE);
    sources.insert(MODULE.into(), changed.clone());
    assert!(verify(&sources, &inventory).unwrap_err().starts_with("production module changed: retention.rs\t"));
    let refreshed = refresh_fixture_module(MODULE, &changed, &inventory);
    assert!(verify(&sources, &refreshed).unwrap_err().starts_with("query owner changed: retention.rs::"));

    let changed = SOURCE.replace("seed org", "test fixture org");
    assert_ne!(changed, SOURCE);
    sources.insert(MODULE.into(), changed);
    verify(&sources, &inventory).unwrap();

    let row = inventory
        .lines()
        .find(|row| row.starts_with("retention.rs::RetentionRepository::purge_telemetry#2\t"))
        .unwrap();
    let (key, fields) = row.split_once('\t').unwrap();
    let without_target = inventory.lines().filter(|line| *line != row).collect::<Vec<_>>().join("\n");
    assert_eq!(verify(&sources, &without_target).unwrap_err(), format!("missing query site: {key}"));
    for (changed, diagnostic) in [
        (inventory.replace(row, &format!("{row}\n{row}")), "unique and sorted"),
        (
            inventory.replace(row, &format!("{key}\t{}", fields.replacen("DELETE", "UPDATE", 1))),
            "operation or target changed",
        ),
        (inventory.replace(row, &row.replacen("\tanalytics_events\t", "\tevents\t", 1)), "operation or target changed"),
        (inventory.replace(row, &row.replacen("\tlifecycle\t", "\ttenant-scoped\t", 1)), "invalid query disposition"),
        (inventory.replace(row, &format!("{}\t ", row.rsplit_once('\t').unwrap().0)), "invalid query disposition"),
    ] {
        assert_ne!(changed, inventory);
        assert!(verify(&sources, &changed).unwrap_err().contains(diagnostic), "{diagnostic}");
    }
}

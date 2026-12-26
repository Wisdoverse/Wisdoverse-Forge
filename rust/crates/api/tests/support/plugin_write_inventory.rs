use super::repository_scope_inventory::{module_fixture, refresh_fixture_module, verify};

const MODULE: &str = "plugin.rs";
const SOURCE: &str = include_str!("../../src/repositories/plugin.rs");

#[test]
fn plugin_inventory_matches_repository_writes() {
    let (sources, inventory) = module_fixture(MODULE, SOURCE);
    verify(&sources, &inventory).unwrap();
}

#[test]
fn plugin_inventory_detects_source_and_classification_drift() {
    let (mut sources, inventory) = module_fixture(MODULE, SOURCE);
    let changed = SOURCE.replacen(".bind(enabled)", ".bind((enabled))", 1);
    assert_ne!(changed, SOURCE);
    sources.insert(MODULE.into(), changed.clone());
    assert!(verify(&sources, &inventory).unwrap_err().starts_with("production module changed: plugin.rs\t"));
    let refreshed = refresh_fixture_module(MODULE, &changed, &inventory);
    assert!(verify(&sources, &refreshed).unwrap_err().starts_with("query owner changed: plugin.rs::"));
    sources.insert(MODULE.into(), SOURCE.into());

    let creation = inventory.lines().find(|row| row.starts_with("plugin.rs::PluginRepository::create#1\t")).unwrap();
    let delete = inventory.lines().find(|row| row.starts_with("plugin.rs::PluginRepository::delete#1\t")).unwrap();
    for (changed, diagnostic) in [
        (inventory.replace(&format!("{delete}\n"), ""), "missing query site"),
        (inventory.replace(delete, &format!("{delete}\n{delete}")), "unique and sorted"),
        (inventory.replacen("\ttenant-scoped\t", "\tlifecycle\t", 1), "invalid query disposition"),
        (inventory.replacen("\tplain-insert\t", "\tcreation\t", 1), "invalid query disposition"),
        (inventory.replacen("\tDELETE\tplugins\t", "\tDELETE\tagent_plugins\t", 1), "operation or target changed"),
        (inventory.replacen(creation.rsplit_once('\t').unwrap().1, " ", 1), "invalid query disposition"),
    ] {
        assert_ne!(changed, inventory);
        assert!(verify(&sources, &changed).unwrap_err().contains(diagnostic), "{diagnostic}");
    }
}

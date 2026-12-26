use quote::ToTokens;
use sha2::{Digest, Sha256};
use syn::File;

pub(super) fn fingerprint(node: &impl ToTokens) -> String {
    hex::encode(Sha256::digest(node.to_token_stream().to_string()))
}

pub(super) fn production_module(source: &str, filename: &str) -> Result<File, String> {
    let mut module = syn::parse_file(source).map_err(|error| error.to_string())?;
    if module.shebang.is_some() {
        return Err(format!("{filename} has a shebang"));
    }
    module.items.retain(|item| !super::item_attrs(item).iter().any(super::is_test_only_cfg));
    Ok(module)
}

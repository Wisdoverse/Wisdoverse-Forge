use crate::client::ResponseKind;
use crate::context::CliContext;
use crate::error::{CliError, CliResult};
use crate::output::{self, Column};
use serde_json::Value;
use std::io::Write;

const COLUMNS: &[Column] = &[
    Column { header: "USER ID", field: "user_id" },
    Column { header: "ORGANIZATION ID", field: "org_id" },
    Column { header: "ROLE", field: "role" },
];

pub async fn run(ctx: &CliContext, stdout: &mut dyn Write) -> CliResult<()> {
    let result = ctx
        .client
        .do_request(reqwest::Method::GET, "/api/v1/me", None, ResponseKind::Auto)
        .await?
        .unwrap_or(Value::Null);
    output::format(stdout, &ctx.format, COLUMNS, &result, None).map_err(|e| CliError::Other(e.to_string()))
}

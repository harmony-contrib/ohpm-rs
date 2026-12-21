//! Emit one machine-readable report, even when the audit is incomplete.

use anyhow::Result;
use ohpm_core::audit::{AuditReport, AuditStatus};

use crate::cli::AuditArgs;

pub fn run(args: AuditArgs) -> Result<()> {
    let prefix = match args.prefix {
        Some(prefix) => prefix,
        None => {
            let cwd = std::env::current_dir()?;
            ohpm_core::config::find_local_prefix(&cwd).unwrap_or(cwd)
        }
    };
    let report = AuditReport::read(&prefix, args.advisories.as_deref());
    println!("{}", serde_json::to_string_pretty(&report)?);
    match report.status {
        AuditStatus::NoMatch => Ok(()),
        AuditStatus::Findings => anyhow::bail!("Advisories matched locked dependencies"),
        _ => anyhow::bail!("Audit incomplete"),
    }
}

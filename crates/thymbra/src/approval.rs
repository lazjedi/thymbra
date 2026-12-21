//! `thymbra approvals [--json]` and `thymbra approvals revoke <procedure>
//! [--plan <step>] [--yes]` (`docs/spec/interfaces.md`, *Approvals*): this
//! workspace's procedure approvals and stored `plan_approval: once` plans,
//! which live in the user config folder (ADR-004).
//!
//! Listing reads the files and needs no daemon. Revoking goes through the
//! daemon, which it starts if needed, as `cancel` does: taking back a
//! procedure's approval also cancels its open runs.

use std::io::{BufRead, IsTerminal, Write};

use anyhow::bail;
use thymbra_core::approvals::ApprovalStore;
use thymbra_core::workspace::Workspace;
use thymbra_faces::protocol::{ApprovalList, ApprovalState, Call, Revoked, RunSummary};
use thymbra_faces::read;

use crate::{connect, render};

fn list(ws: &Workspace) -> anyhow::Result<ApprovalList> {
    let store = ApprovalStore::for_workspace(ws.root())?;
    read::approvals(ws, &store).map_err(anyhow::Error::msg)
}

/// The list as text, or as JSON for the desktop app.
pub fn show(ws: &Workspace, json: bool) -> anyhow::Result<String> {
    let l = list(ws)?;
    if json {
        return Ok(format!("{}\n", serde_json::to_string(&l)?));
    }
    Ok(render_list(&l))
}

fn render_list(l: &ApprovalList) -> String {
    if l.procedures.is_empty() && l.plans.is_empty() {
        return "This workspace has no procedure approvals and no stored plans\n".into();
    }
    let mut out = String::new();
    if !l.procedures.is_empty() {
        out.push_str("Procedure approvals\n");
        for p in &l.procedures {
            let when = p.approved_at.map(render::time).unwrap_or_default();
            let note = match p.state {
                ApprovalState::Approved => "",
                ApprovalState::Outdated => "  (outdated: its capabilities changed since)",
                ApprovalState::Invalid => "  (its file has errors now)",
                ApprovalState::Gone => "  (no procedure has this id now)",
            };
            out.push_str(&format!("  {:<20} approved {when}{note}\n", p.procedure));
        }
    }
    if !l.plans.is_empty() {
        out.push_str("Stored plans (plan_approval: once)\n");
        for p in &l.plans {
            let note = if p.in_use { "" } else { "  (not in use)" };
            out.push_str(&format!(
                "  {} › {}  approved {}{note}\n",
                p.procedure,
                p.step,
                render::time(p.approved_at)
            ));
            out.push_str(&render::plan_lines(&p.plan, "    "));
        }
    }
    out.push_str("Take one back: thymbra approvals revoke <procedure> [--plan <step>]\n");
    out
}

/// Whether revoking its procedure's approval cancels run `r`: it runs or
/// waits under the approval. A pending run, and one that waits for a new
/// approval, wait for one after it as well (the engine's `revoke_approval`).
fn cancelled_by_revoking(r: &RunSummary) -> bool {
    matches!(r.status.as_deref(), Some("running" | "waiting"))
        && !r.waiting.iter().any(|w| w.step.is_none())
}

/// Takes back `procedure`'s approval, cancelling its open runs after asking
/// (`--yes` does not ask), or forgets the stored plan of step `plan`.
pub async fn revoke(
    ws: &Workspace,
    procedure: &str,
    plan: Option<&str>,
    yes: bool,
) -> anyhow::Result<()> {
    if plan.is_none() {
        let q = read::run_query(
            Some(procedure.into()),
            Some("pending,running,waiting"),
            None,
            None,
            Some(0),
        )
        .map_err(anyhow::Error::msg)?;
        let open: Vec<_> = read::runs(&read::local_index(ws), &q)
            .map_err(anyhow::Error::msg)?
            .runs
            .into_iter()
            .rev()
            .filter(cancelled_by_revoking)
            .collect();
        if !open.is_empty() && !yes {
            if !std::io::stdin().is_terminal() {
                bail!(
                    "revoking cancels the {} open runs of `{procedure}`: add --yes",
                    open.len()
                );
            }
            println!("Revoking also cancels the open runs of `{procedure}`:");
            for r in &open {
                println!("  {}  {}", r.run_id, r.status.as_deref().unwrap_or(""));
            }
            print!("Revoke the approval and cancel them? [y/N] ");
            std::io::stdout().flush()?;
            let mut answer = String::new();
            std::io::stdin().lock().read_line(&mut answer)?;
            if !matches!(answer.trim(), "y" | "Y" | "yes") {
                println!("Nothing changed");
                return Ok(());
            }
        }
    }
    let mut c = connect::ensure(ws).await?;
    let done: Revoked = c
        .call(Call::RevokeApproval {
            procedure: procedure.into(),
            plan: plan.map(Into::into),
        })
        .await?;
    match plan {
        Some(step) => println!(
            "Forgot the stored plan of step `{step}` of `{procedure}`; its next plan asks again"
        ),
        None => {
            println!("Revoked the approval of `{procedure}`; its next runs wait for a new one");
            for run in done.cancelled {
                println!("Cancelled run {run}");
            }
        }
    }
    Ok(())
}

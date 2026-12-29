//! Host-owned task material assembly. No model calls and no authorization here.
//! Runtime grants remain authoritative; renderers only describe them.
mod budget;
mod dispatch;
mod review;
mod review_prefix;
pub(crate) mod visibility;
pub(crate) use budget::{section, shares};
pub(crate) use dispatch::{ordinary, ordinary_triage};
pub(crate) use review::{review_entry, review_goal, review_system, stage_with_changes};
#[cfg(test)]
pub(crate) use review::stage;
pub(crate) use review_prefix::{final_review_plan_state_notice, prefer_parent_context, private_review_workspace, DelegatedContext, ParentRequestPrefix, PlanReviewReuse};
#[cfg(test)]
mod tests;

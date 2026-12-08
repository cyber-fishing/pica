//! GPUI task lifecycle types backed by the shared workbench registry.

use super::work::{Operation, WorkStatus};

pub(crate) use pica_workbench::tasks::{Completion, Phase, Scope, TaskId, TaskKind, TaskToken};

/// Task progress with the GPUI host's operation and stage status payloads.
pub(crate) type Progress = pica_workbench::tasks::Progress<Operation, WorkStatus>;
/// Task state with the GPUI host's progress payloads.
pub(crate) type Task = pica_workbench::tasks::Task<Operation, WorkStatus>;
/// Task registry with the GPUI host's progress payloads.
pub(crate) type Registry = pica_workbench::tasks::Registry<Operation, WorkStatus>;

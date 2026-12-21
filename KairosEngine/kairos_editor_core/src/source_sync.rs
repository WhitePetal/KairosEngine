//! Questions about source-asset conflicts.
//!
//! The host compares a source file's fresh content with its import record
//! and the local asset files. When both the source and the local asset
//! changed the same asset the host must not pick a winner: it fills a
//! [`SourceSyncDialog`] and asks the user. This slice is the data the dialog
//! draws and the user's answer; it does no IO and knows no asset types.
//!
//! The three fingerprints are shown as hex strings: they are the `base`, the
//! source's current value and the local asset's value the host compared.

use std::path::PathBuf;

/// State of the source-sync slice.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SourceSyncState {
    /// The conflict dialog currently shown; `None` means nothing is pending.
    pub dialog: Option<SourceSyncDialog>,
    /// A host failure the user should see (a broken source, a failed apply…).
    pub error: Option<String>,
}

/// One source file whose reimport needs the user's decision.
#[derive(Clone, Debug, PartialEq)]
pub struct SourceSyncDialog {
    /// Project-relative path of the source file.
    pub source: String,
    /// The blocking items, in plan order.
    pub conflicts: Vec<SourceConflict>,
    /// True when every blocking item is a content conflict, so the two
    /// buttons (`Keep Local`, `Use Source`) can answer all of them.
    pub all_content: bool,
}

/// One blocking item of a reimport plan.
#[derive(Clone, Debug, PartialEq)]
pub struct SourceConflict {
    /// Asset guid as text (`""` when the source's identity claims disagree).
    pub guid: String,
    /// Asset kind's stable name (for example `mesh`).
    pub kind: String,
    /// The source-side display name.
    pub name: String,
    /// Why this item is blocking.
    pub detail: SourceConflictDetail,
}

/// Why one item blocks a reimport.
#[derive(Clone, Debug, PartialEq)]
pub enum SourceConflictDetail {
    /// Both sides changed the same asset differently.
    Content {
        /// Fingerprint of the last successfully synced value.
        base: String,
        /// Fingerprint of the value the source now offers.
        source: String,
        /// Fingerprint of the current local asset.
        local: String,
    },
    /// The source's identity claims disagree with the import record.
    Identity(String),
    /// The import record names an asset whose local asset file is gone.
    LocalMissing,
}

/// What the user chose for every content conflict of one source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceSyncChoice {
    /// Adopt the source's value for the conflicted assets.
    UseSource,
    /// Keep the local value; it becomes a local-only change for export.
    KeepLocal,
}

/// Intents of the source-sync slice.
#[derive(Clone, Debug, PartialEq)]
pub enum SourceSyncAction {
    /// Ask the host to compare every recorded source again.
    CheckRequested,
    /// The user explicitly asked to reimport all changed sources. The host may
    /// apply clean source changes; a blocking plan still becomes a prompt.
    ReimportRequested,
    /// The user explicitly asked to write local-only changes back to their
    /// source files.
    ExportRequested,
    /// The host found a blocking plan and asks the user.
    Prompt(SourceSyncDialog),
    /// The user answered every content conflict of this source.
    Decided {
        /// The source the dialog was about.
        source: String,
        /// The user's answer.
        choice: SourceSyncChoice,
    },
    /// The user closed the dialog without answering.
    Dismissed,
    /// A host operation failed; the app shows the message and the user closes it.
    Failed(String),
}

/// Host work for source-sync decisions.
#[derive(Clone, Debug, PartialEq)]
pub enum SourceSyncEffect {
    /// Compare every recorded source; answer with [`SourceSyncAction::Prompt`]
    /// when one blocks.
    Check {
        /// Project root the store and the sources are resolved against.
        root: PathBuf,
    },
    /// Explicitly reimport every recorded source: clean changes apply, a
    /// blocking plan becomes a prompt.
    Reimport {
        /// Project root.
        root: PathBuf,
    },
    /// Write local-only source-asset changes back to their source files.
    Export {
        /// Project root.
        root: PathBuf,
    },
    /// Apply the user's answer to every content conflict of `source`, then
    /// re-check.
    Resolve {
        /// Project root.
        root: PathBuf,
        /// Project-relative source path.
        source: String,
        /// The user's answer.
        choice: SourceSyncChoice,
    },
}

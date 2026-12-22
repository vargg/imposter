//! The eframe application: owns all UI state and turns user actions into background work.
//!
//! Widgets never touch the database or network. They emit [`Action`]s while drawing; after the
//! frame, [`ImposterApp::handle`] applies them. Background results come back as [`Message`]s,
//! drained at the start of each frame. Results carry the selection generation they were
//! started under, so a late result never replaces another request's state.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use egui::ViewportCommand;
use imposter_app::core::execution::{ExecutionRecord, Outcome as ExchangeOutcome, Response};
use imposter_app::core::ids::{CollectionId, EnvironmentId, ExecutionId, FolderId, RequestId};
use imposter_app::core::model::{BodyType, EnvColor, FormItem, OAuth2, Request, Variables};
use imposter_app::core::run_report::Step as ReportStep;
use imposter_app::core::run_result::RunResult;
use imposter_app::core::settings::AppSettings;
use imposter_app::core::variables::{SecretScope, Snapshot};
use imposter_app::executor::{self, ExecuteError, Executed};
use imposter_app::formats::native::NativeDocument;
use imposter_app::http::cookies::StoredCookie;
use imposter_app::oauth::TokenState;
use imposter_app::runtime::{Bridge, TaskId};
use imposter_app::saver::{Saver, State as SaveState};
use imposter_app::store::collections::{self, Collection, IndexedRequest, IndexedRunTarget, Tree};
use imposter_app::store::environments::{self, Environment};
use imposter_app::store::executions::{self, ExecutionSummary};
use imposter_app::store::kv::{self, Table};
use imposter_app::store::{Store, StoreError, StoreHandle, files, scopes, secrets};
use imposter_app::transfer::HeadlessResult;
use imposter_app::transfer::{self, ExportScope, ImportKind, ImportPreview};
use imposter_app::{ops, store};
use serde_json::Value;

use crate::dialogs::{ConfirmPurpose, Dialog, GuardChoice, NamePurpose, Outcome};
use crate::editor::{Editor, InvalidOptions, OptionField};
use crate::layout::WorkspaceLayout;
use crate::settings_screen::{Category, SettingsForm};
use crate::theme::{self, Tone};
use crate::tree::{NodeId, TreeView};
use crate::vars::{self, Scope};
use crate::widgets::{FileRequest, Inspection, SaveStatus, SaveWord, ViewerState};

/// How long shutdown waits for background work before aborting it.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);
/// Autosave waits this long after the last edit.
pub const AUTOSAVE_DELAY: f64 = 0.5;

const LAST_KEY: &str = "last";
const RECENT_KEY: &str = "recent_requests";
const APPEARANCE_KEY: &str = "appearance";
/// The Load screen's last plan.
const LOAD_KEY: &str = "load_form";

/// How the app looks and how much of a response it shows: UI preferences, kept in UI state
/// beside the layout rather than in the application settings, which also govern sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Appearance {
    pub theme: theme::ThemeChoice,
    pub density: theme::Density,
    pub preview_limit: crate::viewer::PreviewLimit,
}
const LAYOUT_KEY: &str = "workspace_layout";
const DRAFT_KEY: &str = "draft";
const WINDOW_KEY: &str = "window";

type Failure = String;

fn failure(error: impl std::fmt::Display) -> Failure {
    error.to_string()
}

async fn upgrade_environment_files(db: &StoreHandle) -> Option<String> {
    let error = db.call(files::upgrade_environment_production).await.err()?;
    // A conflict or partial I/O failure can leave a newer snapshot on disk.
    let _ = db.call(files::reload).await;
    Some(format!(
        "Could not upgrade production environments: {error}"
    ))
}

/// What startup reads in one database command.
#[derive(Debug, Clone)]
pub struct Startup {
    settings: AppSettings,
    collections: Vec<Collection>,
    environments: Vec<Environment>,
    active_environment: Option<EnvironmentId>,
    last: Last,
    recent: Vec<RequestId>,
    appearance: Appearance,
    layout: Value,
    draft: Option<Request>,
    load_form: crate::load_screen::LoadForm,
    folder: PathBuf,
    folder_error: Option<String>,
    upgrade_warning: Option<String>,
    globals_shared: bool,
}

/// The open request's file changed on disk while it had unsaved edits: the user chooses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskChange {
    pub id: RequestId,
    pub name: String,
    /// Its file is gone, rather than changed.
    pub deleted: bool,
}

/// What a banner about a change on disk asks the user to choose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskChoice {
    /// Show the file's version; keep the edit as a sibling "(your edits)".
    TakeTheirs,
    /// Keep editing; the next save writes over the file on purpose.
    KeepMine,
    /// The file is gone: keep the editor as a draft that Save puts back.
    KeepAsDraft,
    /// The file is gone: close the editor.
    Close,
    /// The Variables screen's scope changed on disk: show the file's values.
    ReloadVariables,
    /// Keep the Variables screen's unsaved rows; Save writes them over the file.
    KeepVariables,
}

/// What a reload of the collections folder found, and what the app shows of it now.
#[derive(Debug, Clone)]
pub struct Reloaded {
    changes: files::Reloaded,
    /// The open request as its file says now, when it changed.
    open: Option<Request>,
    collections: Vec<Collection>,
    environments: Vec<Environment>,
    active_environment: Option<EnvironmentId>,
    globals_shared: bool,
}

/// The collections folder just switched to, and what it holds.
#[derive(Debug, Clone)]
pub struct Switched {
    folder: PathBuf,
    folder_error: Option<String>,
    upgrade_warning: Option<String>,
    globals_shared: bool,
    collections: Vec<Collection>,
    environments: Vec<Environment>,
    active_environment: Option<EnvironmentId>,
}

/// The last selection, restored at startup.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Last {
    pub collection_id: Option<CollectionId>,
    pub request_id: Option<RequestId>,
}

/// The window's last size and position, restored by `main` before the window opens.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WindowState {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
}

/// Read before the window opens, so blocking is fine: no UI thread is running yet.
#[allow(clippy::disallowed_methods)]
pub fn window_state(store: &StoreHandle) -> Option<WindowState> {
    store
        .call_blocking(|db| kv::get::<WindowState>(db, Table::UiState, WINDOW_KEY))
        .ok()
        .flatten()
}

/// What `--smoke-test` reports: the response status, or why there was none.
pub type SmokeResult = Result<u16, String>;

/// `--smoke-test`: send one request through the real app as soon as it started, then close.
struct SmokeTest {
    url: String,
    sent: bool,
    result: Arc<OnceLock<SmokeResult>>,
}

/// Results of background work, applied on the UI thread.
#[derive(Debug)]
pub enum Message {
    Started(Result<Box<Startup>, Failure>),
    /// The folder chosen for the collections, if one was.
    FolderPicked(Option<PathBuf>),
    /// Something in the collections folder may have changed (the watcher, or focus).
    FolderChanged,
    FolderReloaded(Result<Box<Reloaded>, Failure>),
    /// The edit kept beside its request, and the request as its file says.
    TookTheirs(Result<Box<(Request, Request)>, Failure>),
    FolderSwitched(Result<Box<Switched>, Failure>),
    Filtered(PaneKind, Box<Filtered>),
    MocksLoaded(Result<imposter_app::core::mock::MockConfig, Failure>),
    MocksSaved {
        config: imposter_app::core::mock::MockConfig,
        result: Result<(), Failure>,
    },
    MockListening {
        generation: u64,
        address: String,
    },
    /// A request the mock server answered.
    MockLog {
        generation: u64,
        entry: Box<imposter_app::core::mock::MockLogEntry>,
    },
    MockStopped {
        generation: u64,
        result: Result<(), Failure>,
    },
    LoadFinished {
        generation: u64,
        result: Result<imposter_app::load::Report, NotSent>,
    },
    /// A run ended; `Err` when it could not start (its requests could not be read).
    RunFinished {
        generation: u64,
        result: Result<(), String>,
    },
    Collections {
        select: Option<CollectionId>,
        result: Result<Vec<Collection>, Failure>,
    },
    Tree {
        generation: u64,
        result: Result<Option<Tree>, Failure>,
    },
    Opened {
        generation: u64,
        result: Result<Option<Box<Request>>, Failure>,
    },
    Duplicated {
        generation: u64,
        result: Result<Box<Request>, Failure>,
    },
    Created {
        result: Result<Box<Request>, Failure>,
    },
    Saved {
        id: RequestId,
        result: Result<(), Failure>,
    },
    DraftSaved {
        generation: u64,
        result: Result<Box<Request>, Failure>,
    },
    SendPrepared(Result<executor::DesktopSend, StoreError>),
    Executed {
        generation: u64,
        result: Result<Box<Executed>, NotSent>,
    },
    /// Events of the stream a send is reading, as they arrive.
    StreamEvents {
        generation: u64,
        events: Vec<imposter_app::core::sse::Event>,
    },
    Runs {
        generation: u64,
        result: Result<Vec<ExecutionSummary>, Failure>,
    },
    Run {
        generation: u64,
        result: Result<Option<Box<ExecutionRecord>>, Failure>,
    },
    /// A tree or collection change finished; reload what it touched.
    Changed {
        reload_collections: bool,
        result: Result<(), Failure>,
    },
    Snapshot {
        generation: u64,
        result: Result<Box<Snapshot>, Failure>,
    },
    Environments {
        select: Option<Scope>,
        result: Result<(Vec<Environment>, Option<EnvironmentId>), Failure>,
    },
    /// The cookies kept for the Variables screen's `scope`.
    CookiesLoaded {
        scope: Scope,
        result: Result<Vec<StoredCookie>, Failure>,
    },
    VariablesLoaded {
        scope: Scope,
        /// Its ordinary variables, latest captures, and secrets (none for a collection).
        result: Result<(scopes::EditableScope, Variables), Failure>,
    },
    /// The globals' values are now shared (`true`) or kept here.
    GlobalsShared(Result<bool, Failure>),
    ValueChosen {
        scope: Scope,
        name: String,
        result: Result<(), Failure>,
    },
    CapturesWritten {
        scopes: Vec<Scope>,
        names: Vec<String>,
        result: Result<(), Failure>,
    },
    VariablesSaved {
        scope: Scope,
        result: Result<(), Failure>,
    },
    HistoryPage {
        generation: u64,
        result: Result<Vec<ExecutionSummary>, Failure>,
    },
    HistoryUsage(Result<executions::Usage, Failure>),
    HistoryRecord {
        id: ExecutionId,
        result: Result<Option<Box<ExecutionRecord>>, Failure>,
    },
    /// The result file chosen to open in History, none when cancelled.
    ResultPicked(Option<PathBuf>),
    ResultRead {
        file: String,
        result: Result<HeadlessResult, String>,
    },
    Flushed(Result<(), Failure>),
    /// Background work with nothing to apply (it logs its own failures).
    Done,
    /// Whether a Settings path names a file.
    PathChecked {
        path: String,
        exists: bool,
    },
    FilePicked {
        target: FileRequest,
        path: Option<PathBuf>,
    },
    ImportPicked(Option<PathBuf>),
    ImportDetected {
        path: PathBuf,
        result: Result<ImportKind, Failure>,
    },
    CompanionsPicked {
        path: PathBuf,
        companions: Vec<PathBuf>,
    },
    ImportPreviewed(Result<Box<ImportPreview>, Failure>),
    Imported(Result<CollectionId, Failure>),
    NativeExportPicked {
        scope: Box<ExportScope>,
        path: Option<PathBuf>,
    },
    /// Where to save a response body, if the user chose a place.
    BodySavePicked {
        path: Option<PathBuf>,
        bytes: Vec<u8>,
        cut: bool,
    },
    BodySaved {
        result: Result<PathBuf, String>,
        cut: bool,
    },
    PostmanReady(Result<Box<PostmanExport>, Failure>),
    PostmanExportPicked(Option<PathBuf>),
    Exported(Result<PathBuf, Failure>),
    Curl(Result<(String, bool), Failure>),
    /// Where the open request's token stands, after checking, getting or clearing it.
    Token {
        generation: u64,
        result: Result<TokenState, Failure>,
        /// A new token was got on request, for the status line to say.
        got: bool,
    },
    RequestIndex(Result<Vec<IndexedRequest>, Failure>),
    RunTargets(Result<Vec<IndexedRunTarget>, Failure>),
    SettingsLoaded(Result<AppSettings, Failure>),
    SettingsSaved {
        form: SettingsForm,
        result: Result<AppSettings, Failure>,
    },
}

/// A Postman export waiting for review of its warnings and a destination.
#[derive(Debug)]
pub struct PostmanExport {
    document: NativeDocument,
    data: Value,
    warnings: Vec<String>,
}

/// What a test opens sign-in URLs with ([`ImposterApp::script_browser`]).
type ScriptedBrowser = dyn Fn(&str) -> std::io::Result<()> + Send + Sync;

/// A native file dialog. Tests script the answers instead (see
/// [`ImposterApp::script_file_dialogs`]).
#[derive(Debug, Clone)]
enum FileDialog {
    Open {
        title: &'static str,
        filter: Option<(&'static str, &'static [&'static str])>,
    },
    OpenMany {
        title: &'static str,
    },
    Save {
        title: &'static str,
        name: &'static str,
        filter: Option<(&'static str, &'static str)>,
    },
    Folder {
        title: &'static str,
    },
}

/// What the user asked for while drawing a frame.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    SelectCollection(CollectionId),
    /// Highlight a tree node without opening anything (a folder becomes the parent for new items).
    Select(NodeId),
    OpenRequest(RequestId),
    DuplicateRequest(RequestId),
    Prompt(Dialog),
    /// Put `node` under `target` (a folder, or the collection root) at `index` among its
    /// new siblings, counted without it; `usize::MAX` puts it last.
    Move {
        node: NodeId,
        target: Option<FolderId>,
        index: usize,
    },
    Save,
    Send,
    PickFile(FileRequest),
    /// Save a response body to a file the user picks; `cut` when it was cut at capture.
    SaveBody {
        bytes: Vec<u8>,
        name: &'static str,
        cut: bool,
    },
    ResponseTool(PaneKind, crate::widgets::ViewerTool),
    /// Append a check to the open request and show its Tests tab.
    AddCheck(imposter_app::core::check::Check),
    /// Append a capture to the open request and show its Tests tab.
    AddCapture(imposter_app::core::capture::Capture),
    ShowRun(ExecutionId),
    Screen(Screen),
    /// Open a request from any collection, switching to that collection first.
    OpenIn {
        collection: CollectionId,
        request: RequestId,
    },
    ToggleSidebar,
    /// Switch between side by side and stacked.
    ToggleLayout,
    ChooseLayout(crate::layout::Orientation),
    /// Choose and remember the theme and density.
    SetAppearance(Appearance),
    /// Choose another collections folder (Settings).
    ChooseCollectionsFolder,
    /// Answer a banner about a change on disk.
    Disk(DiskChoice),
    /// A curl command pasted over the whole URL: it replaces the open request's contents.
    PasteCurl(String),
    /// Re-indent a JSON body, its tokens and placeholders as typed.
    FormatBody,
    /// Switch the active execution environment (`None`: globals only).
    SetEnvironment(Option<EnvironmentId>),
    /// Open the Variables screen on the active environment (Global without one).
    ManageEnvironments,
    /// The inspector's "Open definition": edit `name` in `scope`.
    OpenDefinition(Scope, String),
    /// Open the Variables screen on a scope with a new row for an undefined name.
    DefineVariable(Scope, String),
    OpenVariablesScope(Scope),
    /// The inspector's saved values: make `value` the current value of `name` in `scope`.
    ChooseValue {
        scope: Scope,
        name: String,
        value: String,
    },
    DeferVariableSelection(ValueClick),
    Variables(VariablesAction),
    History(HistoryAction),
    /// Pick a collection file and review its import.
    Import,
    /// Choose what to export from the selected collection.
    Export,
    /// A Settings screen field changed.
    SettingsEdited,
    /// Find out whether a path typed on the Settings screen names a file.
    CheckPath(String),
    Mock(crate::mock_screen::MockAction),
    Load(crate::load_screen::LoadAction),
    /// Load-test this request: make it the Load screen's target and go there.
    LoadTarget(crate::load_screen::Target),
    /// The same for a request of the open collection's tree.
    LoadRequest(RequestId),
    Run(crate::run_screen::RunAction),
    /// Run this collection or folder: make it the Run screen's target and go there.
    RunTarget(crate::run_screen::RunTarget),
    /// The same for the open collection (`None`) or one of its folders.
    RunFolder(Option<FolderId>),
    /// Copy the open request as a curl command with resolved values.
    CopyCurl,
    /// The open request's OAuth 2.0 token, from the Auth tab.
    Token(TokenAction),
    /// The editor changed: `url` when the URL itself was edited, `params` for the query rows.
    Edited {
        url: bool,
        params: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Screen {
    #[default]
    Requests,
    Variables,
    History,
    Settings,
    Mocks,
    Load,
    Run,
}

/// The Settings screen: the form, the saved baseline it is compared with, and save state.
#[derive(Debug)]
pub struct SettingsScreen {
    pub form: SettingsForm,
    pub(crate) category: Category,
    /// The stored settings, including those the screen does not show.
    base: AppSettings,
    baseline: Option<SettingsForm>,
    /// A problem the save controls show until the next edit; otherwise the state follows
    /// from the form.
    pub status: Option<SaveWord>,
    saving: bool,
    loading: bool,
    /// Saving or discarding resolves an app close.
    closing: bool,
    /// Whether each path typed in a path field names a file; `None` while it is checked.
    pub paths: std::collections::HashMap<String, Option<bool>>,
}

impl Default for SettingsScreen {
    fn default() -> Self {
        let base = AppSettings::default();
        Self {
            form: SettingsForm::new(&base),
            category: Category::default(),
            base,
            baseline: None,
            status: None,
            saving: false,
            loading: false,
            closing: false,
            paths: std::collections::HashMap::new(),
        }
    }
}

impl SettingsScreen {
    pub fn is_loaded(&self) -> bool {
        self.baseline.is_some()
    }

    pub fn is_saving(&self) -> bool {
        self.saving
    }

    pub fn dirty(&self) -> bool {
        self.baseline.as_ref().is_some_and(|b| *b != self.form)
    }

    pub(crate) fn category_dirty(&self, category: Category) -> bool {
        self.baseline
            .as_ref()
            .is_some_and(|baseline| category.changed(&self.form, baseline))
    }

    fn refresh_status(&mut self) {
        self.status = None;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryAction {
    Refresh,
    /// The filter text changed: start again from the newest match.
    Filtered,
    Newer,
    Older,
    OnlyCurrent(bool),
    Select(ExecutionId),
    Restore,
    /// Copy the selected execution's request as curl.
    CopyCurl,
    Clear,
    /// Choose a result file `imposter send` wrote and show it in the details.
    OpenResult,
    CloseResult,
    ResultStep(usize),
}

/// A result file shown in History's details. It is not stored: closing it, or choosing an
/// execution, puts it away.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenedResult {
    pub file: String,
    pub document: HeadlessResult,
    pub step: usize,
}

impl OpenedResult {
    pub fn current(&self) -> Option<&RunResult> {
        match &self.document {
            HeadlessResult::Send(result) => Some(result),
            HeadlessResult::Run(report) => match report.steps.get(self.step)? {
                ReportStep::Ran(result) => Some(result),
                ReportStep::Skipped { .. } => None,
            },
        }
    }
}

/// What History's details show; the response first, as it is what a run is looked up for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HistoryTab {
    Request,
    #[default]
    Response,
}

pub const HISTORY_PAGE: u64 = 50;

/// The History screen: pages of executions and the details of the selected one.
#[derive(Default)]
pub struct HistoryScreen {
    pub only_current: bool,
    /// The filter language of the sidebar, with `status:` and `env:`.
    pub filter: String,
    pub offset: u64,
    pub rows: Vec<ExecutionSummary>,
    pub selected: Option<ExecutionId>,
    pub record: Option<ExecutionRecord>,
    /// A result file shown instead of a selected execution.
    pub opened: Option<OpenedResult>,
    /// The selected execution's request as sent.
    pub request: Option<crate::viewer::SentRequest>,
    pub request_tab: SentTab,
    pub request_body_view: ViewerState,
    pub request_headers_view: ViewerState,
    pub response: ResponsePane,
    pub tab: HistoryTab,
    pub status: Option<(String, Tone)>,
    pub loaded: bool,
    /// What history holds now, beside the limits; `None` until first read.
    pub usage: Option<executions::Usage>,
    generation: u64,
}

fn show_result_step(history: &mut HistoryScreen, limit: crate::viewer::PreviewLimit) {
    let result = history.opened.as_ref().and_then(OpenedResult::current);
    history.request = result
        .and_then(|result| result.request.as_ref())
        .map(crate::viewer::result_request);
    if history.request.is_none() {
        history.tab = HistoryTab::Response;
    }
    history.request_body_view = ViewerState::default();
    history.request_headers_view = ViewerState::default();
    history.response = ResponsePane::default();
    if let Some(response) = result.and_then(RunResult::response) {
        history.response.show(response, limit);
    }
    if let Some(notice) = result
        .and_then(|result| result.response.as_ref())
        .and_then(crate::viewer::result_notice)
    {
        history.response.notice = Some((notice, Tone::Muted));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VariablesAction {
    SelectScope(Scope),
    EditValue {
        row: u64,
        index: usize,
        chip: egui::Id,
    },
    Save,
    /// Back to the stored rows, after asking.
    Revert,
    /// Remove every row, after asking; an unsaved edit.
    ClearAll,
    /// Remove the cookie at this place in the list, after asking; written at once.
    RemoveCookie(usize),
    /// Remove every cookie of the scope, after asking; written at once.
    ClearCookies,
    Edited,
    NewEnvironment,
    RenameEnvironment(EnvironmentId),
    DeleteEnvironment(EnvironmentId),
    /// Write the globals' values to `globals.yaml`, or keep them on this computer.
    ShareGlobals(bool),
}

#[derive(Debug)]
pub(crate) enum ScreenNavigation {
    Show(Screen),
    OpenRequest(CollectionId, RequestId),
    Load(crate::load_screen::Target),
    Run(crate::run_screen::RunTarget),
    OpenResult,
    VariablesScope(Scope),
}

/// Changes that replace the Variables screen's rows go through its own guard.
#[derive(Debug)]
enum VarTransition {
    Scope(Scope),
    NewEnvironment,
    RenameEnvironment(EnvironmentId),
    DeleteEnvironment(EnvironmentId),
    OpenDefinition(Scope, String),
    /// Show the Variables screen on `scope`.
    Open(Scope),
    /// Open `scope` with a new row for `name`, unless it already has one.
    Define(Scope, String),
    ShareGlobals(bool),
    Screen(ScreenNavigation),
    Close,
}

#[derive(Debug)]
pub(crate) enum SaveTransition<T> {
    Automatic(T),
    Manual(T),
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum VariablesTab {
    #[default]
    Variables,
    Secrets,
    Cookies,
}

/// The Variables screen: one scope's rows, edited independently of requests.
#[derive(Debug, Default)]
pub struct VariablesScreen {
    pub scope: Scope,
    pub(crate) tab: VariablesTab,
    pub rows: Vec<vars::VariableRow>,
    baseline: Vec<vars::VariableRow>,
    pub(crate) value_click: Option<ValueClick>,
    /// The scope's secrets, edited and saved with its variables; a collection has none.
    pub secrets: Vec<vars::Row>,
    secret_baseline: Vec<vars::SecretEntry>,
    /// A problem the save controls show until the next edit; otherwise the state follows
    /// from the rows.
    pub status: Option<SaveWord>,
    pub loaded: bool,
    /// A name to highlight after "Open definition".
    pub highlight: Option<String>,
    /// A name to add as a new row once the scope has loaded ("Define" from a blocked send).
    define: Option<String>,
    /// The cookies kept for the scope's requests (Global: those sent without an
    /// environment); none for a collection. Changed at once, never by Save.
    pub cookies: Vec<StoredCookie>,
    /// The cookie whose removal is being confirmed.
    removing_cookie: Option<StoredCookie>,
    pending: Option<SaveTransition<VarTransition>>,
    saving: Option<VariableSave>,
    autosave_due: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ValueClick {
    pub(crate) row: u64,
    pub(crate) value: String,
    pub(crate) chip: egui::Id,
    pub(crate) rect: egui::Rect,
    pub(crate) deadline: f64,
}

#[derive(Debug)]
struct VariableSave {
    rows: Vec<vars::VariableRow>,
    secrets: Vec<vars::SecretEntry>,
}

impl VariablesScreen {
    fn value_row(&mut self, key: u64) -> Option<&mut vars::VariableRow> {
        if !self.loaded {
            return None;
        }
        self.rows.iter_mut().find(|row| row.key == key)
    }

    pub fn dirty(&self) -> bool {
        self.loaded
            && (self
                .rows
                .iter()
                .filter(|row| !row.blank())
                .ne(&self.baseline)
                || vars::secret_entries(&self.secrets) != self.secret_baseline)
    }

    pub fn is_saving(&self) -> bool {
        self.saving.is_some()
    }

    pub(crate) fn has_pending_selection_change(&self) -> bool {
        self.value_click.as_ref().is_some_and(|click| {
            self.rows
                .iter()
                .any(|row| row.key == click.row && row.ordinary_selection_changes(&click.value))
        })
    }
}

/// Navigations that replace the editor go through the unsaved-changes guard.
#[derive(Debug, Clone, PartialEq)]
enum Navigation {
    Open(RequestId),
    OpenIn {
        collection: CollectionId,
        request: RequestId,
    },
    Duplicate {
        id: RequestId,
        edited: Option<Box<imposter_app::core::model::RequestTemplate>>,
    },
    SelectCollection(CollectionId),
    CreateRequest {
        folder: Option<FolderId>,
        name: String,
    },
    CreateCollection(String),
    /// Read the collections from another folder.
    SwitchFolder(PathBuf),
    /// Put a request in the editor as an unsaved draft (from history or curl), then show
    /// `status`.
    Restore {
        request: Box<Request>,
        status: &'static str,
        /// The run the draft comes from, shown as its response.
        response: Option<Box<Response>>,
    },
    /// Write a reviewed import, then show the new collection.
    Import {
        preview: Box<ImportPreview>,
        remove_unsupported: bool,
    },
    Close,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum GuardStage {
    Asking,
    /// Waiting for the save of this request (or a draft save).
    Saving,
    NamingDraft,
}

#[derive(Debug, Clone, PartialEq)]
struct Guard {
    next: Navigation,
    stage: GuardStage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseState {
    Open,
    /// Waiting for background work to finish.
    Draining,
    /// Unsaved changes are being resolved.
    Guarding,
    /// UI state is being written.
    Flushing,
    Ready,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EditorTab {
    Params,
    Headers,
    #[default]
    Body,
    Auth,
    Cookies,
    Settings,
    Docs,
    Tests,
    Captures,
    Scripts,
}

impl EditorTab {
    pub const PRIMARY: [(Self, &'static str); 4] = [
        (Self::Body, "Body"),
        (Self::Auth, "Auth"),
        (Self::Params, "Query"),
        (Self::Headers, "Headers"),
    ];
    pub const MORE: [(Self, &'static str); 6] = [
        (Self::Cookies, "Cookies"),
        (Self::Settings, "Settings"),
        (Self::Docs, "Docs"),
        (Self::Tests, "Tests"),
        (Self::Captures, "Captures"),
        (Self::Scripts, "Scripts"),
    ];
}

pub struct EditorPane {
    pub editor: Editor,
    pub tab: EditorTab,
    pub invalid: Vec<(OptionField, &'static str)>,
    pub custom_method: Option<String>,
    /// "Clear all" confirmations per table: queries, headers, cookies, form, multipart.
    pub confirm_clear: [bool; 5],
    pub token: TokenView,
    pub(crate) body_editor: crate::body_editor::State,
}

/// What the Auth tab knows of the open request's OAuth 2.0 token.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TokenView {
    /// The settings and environment it was read for; when either changes it is read again.
    pub checked: Option<(OAuth2, Option<EnvironmentId>)>,
    pub state: Option<Result<TokenState, Failure>>,
    /// A check, a request for a token or a clear is under way.
    pub busy: bool,
    /// The sign-in waiting for the browser, which Cancel stops.
    pub signing_in: Option<TaskId>,
}

/// What the Auth tab asks of the open request's token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenAction {
    /// Read where it stands.
    Check,
    /// Ask for a new one now.
    Get,
    /// Forget the cached one.
    Clear,
    /// Stop waiting for the browser.
    Cancel,
}

impl EditorPane {
    fn new(editor: Editor) -> Self {
        Self {
            editor,
            tab: EditorTab::default(),
            invalid: Vec::new(),
            custom_method: None,
            confirm_clear: [false; 5],
            token: TokenView::default(),
            body_editor: crate::body_editor::State::default(),
        }
    }
}

/// The tabs of History's request as sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SentTab {
    #[default]
    Body,
    Headers,
}

/// The tabs of a response viewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResponseTab {
    #[default]
    Body,
    Headers,
    /// Results of the request's checks; offered only when the response has some.
    Tests,
    /// The request as sent, generated values included; offered once one was sent.
    Request,
    /// An event stream's events; offered for a `text/event-stream` response.
    Events,
}

pub struct ResponsePane {
    pub response: Option<Response>,
    pub notice: Option<(String, Tone)>,
    pub(crate) captures_not_set: Option<CapturesNotSet>,
    pub(crate) pending_tool: Option<crate::widgets::ViewerTool>,
    pub pending: bool,
    pub runs: Vec<ExecutionSummary>,
    pub shown_run: Option<ExecutionId>,
    pub tab: ResponseTab,
    pub body_view: ViewerState,
    pub headers_view: ViewerState,
    /// Headers as the raw text the viewer shows, instead of a table.
    pub headers_raw: bool,
    /// The formatted preview of `response`, computed once per response.
    pub preview: Option<(crate::viewer::Preview, String)>,
    /// Folded lines of the formatted body.
    pub body_folds: BTreeSet<usize>,
    /// The last send went nowhere, and why; shown instead of a response.
    pub blocked: Option<NotSent>,
    pub filter: ResponseFilter,
    /// The request that brought the shown response, as one text (`SentRequest::as_text`).
    pub sent: Option<String>,
    pub sent_view: ViewerState,
    /// Identifies the shown response, so a late filter result for another one is dropped.
    shown: u64,
    /// An event stream's events as they arrive, while its send runs.
    pub live_events: Vec<imposter_app::core::sse::Event>,
    /// The event whose whole text is shown under the list.
    pub event_selected: Option<usize>,
    /// How much of a body the preview and filter results show.
    limit: crate::viewer::PreviewLimit,
}

/// Writes deferred because a scope has unsaved edits. Keep names only, including for secrets.
pub(crate) struct CapturesNotSet {
    pub scope: Scope,
    pub names: Vec<String>,
}

impl CapturesNotSet {
    pub fn detail(&self) -> String {
        format!(
            "Not set: {} — the Variables screen has unsaved changes to that scope",
            self.names.join(", ")
        )
    }
}

/// The JSONPath filter of a response viewer. One run is in flight at a time; when it ends,
/// the newest query runs if it changed meanwhile.
#[derive(Debug, Default)]
pub struct ResponseFilter {
    pub open: bool,
    pub query: String,
    pub focus: bool,
    /// The query whose result `result` is, with that result.
    pub result: Option<(String, Result<crate::viewer::Filtered, String>)>,
    pub folds: BTreeSet<usize>,
    document: Option<crate::viewer::Document>,
    running: bool,
}

impl ResponseFilter {
    pub fn open(&mut self) {
        self.open = true;
        self.focus = true;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.query.clear();
    }

    /// The result to show instead of the body: the last finished one while a filter is set.
    pub fn shown(&self) -> Option<&Result<crate::viewer::Filtered, String>> {
        (self.open && !self.query.trim().is_empty())
            .then_some(self.result.as_ref())
            .flatten()
            .map(|(_, result)| result)
    }

    /// Whether the shown result is for an older query.
    pub fn stale(&self) -> bool {
        self.result
            .as_ref()
            .is_none_or(|(query, _)| query != self.query.trim())
    }
}

/// Which response viewer a background result belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneKind {
    Request,
    History,
    Run,
}

/// A filter run to start in the background.
pub struct FilterJob {
    shown: u64,
    query: String,
    source: crate::viewer::FilterSource,
    limit: crate::viewer::PreviewLimit,
}

static NEXT_SHOWN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl Default for ResponsePane {
    fn default() -> Self {
        Self {
            response: None,
            notice: None,
            captures_not_set: None,
            pending_tool: None,
            pending: false,
            runs: Vec::new(),
            shown_run: None,
            tab: ResponseTab::Body,
            body_view: ViewerState::new(),
            headers_view: ViewerState::new(),
            headers_raw: false,
            preview: None,
            body_folds: BTreeSet::new(),
            blocked: None,
            filter: ResponseFilter::default(),
            sent: None,
            sent_view: ViewerState::new(),
            shown: 0,
            live_events: Vec::new(),
            event_selected: None,
            limit: crate::viewer::PreviewLimit::default(),
        }
    }
}

impl ResponsePane {
    pub fn show(&mut self, response: Response, limit: crate::viewer::PreviewLimit) {
        self.limit = limit;
        let preview = crate::viewer::preview(&response, limit);
        let headers = crate::viewer::headers_text(&response);
        self.notice = Some((crate::viewer::notice(&response, &preview), Tone::Muted))
            .filter(|(n, _)| !n.is_empty());
        self.captures_not_set = None;
        self.pending_tool = None;
        self.preview = Some((preview, headers));
        if self.tab == ResponseTab::Tests
            && response.checks.is_empty()
            && response.captures.is_empty()
        {
            self.tab = ResponseTab::Body;
        }
        // A stream opens on its events, as it was shown while it ran.
        if response.stream.is_some() {
            self.tab = ResponseTab::Events;
        } else if self.tab == ResponseTab::Events {
            self.tab = ResponseTab::Body;
        }
        self.live_events.clear();
        self.event_selected = None;
        self.response = Some(response);
        self.blocked = None;
        self.sent = None;
        self.body_folds.clear();
        self.shown = NEXT_SHOWN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // The filter stays open with its query and runs again on the new body.
        let filter = &mut self.filter;
        filter.result = None;
        filter.document = None;
        filter.running = false;
        filter.folds.clear();
    }

    /// Show the same response under another preview limit, keeping the tab and the request.
    pub fn set_limit(&mut self, limit: crate::viewer::PreviewLimit) {
        if limit == self.limit {
            return;
        }
        self.limit = limit;
        let (Some(response), Some((preview, _))) = (&self.response, &mut self.preview) else {
            return;
        };
        let before = crate::viewer::notice(response, preview);
        *preview = crate::viewer::preview(response, limit);
        // Only the notice the preview wrote changes; History's own stays.
        if self
            .notice
            .as_ref()
            .map_or(before.is_empty(), |(notice, _)| *notice == before)
        {
            self.notice = Some((crate::viewer::notice(response, preview), Tone::Muted))
                .filter(|(n, _)| !n.is_empty());
        }
        self.body_folds.clear();
        // A filter result in flight was cut at the old limit: dropped, and run again.
        self.shown = NEXT_SHOWN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.filter.result = None;
        self.filter.running = false;
        self.filter.folds.clear();
    }

    /// The filter run this pane needs now, if any; marks it as running.
    pub fn filter_job(&mut self) -> Option<FilterJob> {
        let response = self.response.as_ref()?;
        let filter = &mut self.filter;
        let query = filter.query.trim();
        if !filter.open
            || query.is_empty()
            || filter.running
            || !filter.stale()
            || !crate::viewer::is_json(response)
        {
            return None;
        }
        filter.running = true;
        let source = match &filter.document {
            Some(document) => crate::viewer::FilterSource::Parsed(Arc::clone(document)),
            None => crate::viewer::FilterSource::Body {
                bytes: response.body.clone(),
                truncated: response.truncated,
            },
        };
        Some(FilterJob {
            shown: self.shown,
            query: query.to_owned(),
            source,
            limit: self.limit,
        })
    }

    fn filtered(&mut self, done: Filtered) {
        if done.shown != self.shown {
            return;
        }
        let filter = &mut self.filter;
        filter.running = false;
        if done.document.is_some() {
            filter.document = done.document;
        }
        filter.result = Some((done.query, done.result));
        filter.folds.clear();
    }

    /// Back to no response. Nothing is said here: the request pane says whether a request
    /// is open, and this pane invites a send.
    fn clear(&mut self) {
        *self = Self::default();
    }
}

struct Execution {
    task: TaskId,
    /// When it was first shown (egui time), for the elapsed time.
    shown_at: Option<f64>,
}

struct SendAttempt {
    request: Request,
    generation: u64,
    screen: Screen,
    environment: Option<EnvironmentId>,
    folder: PathBuf,
    confirmation: Option<executor::ProductionTarget>,
}

impl SendAttempt {
    fn is_current(&self, state: &State) -> bool {
        state.close == CloseState::Open
            && state.generation == self.generation
            && state.screen == self.screen
            && state.active_environment == self.environment
            && state.collections_folder == self.folder
            && state.editor.as_ref().is_some_and(|pane| {
                pane.editor
                    .to_request()
                    .is_ok_and(|request| request == self.request)
            })
    }
}

/// What the status bar says: the latest action's result, in plain language.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusLine {
    pub text: String,
    pub tone: Tone,
    lasting: Lasting,
}

impl StatusLine {
    /// Whether the message still applies with `generation` and `screen` showing at `now`.
    fn applies(&mut self, generation: u64, screen: Screen, now: f64) -> bool {
        match &mut self.lasting {
            Lasting::While {
                generation: g,
                screen: s,
            } => *g == generation && *s == screen,
            Lasting::For { seconds, shown_at } => now - *shown_at.get_or_insert(now) < *seconds,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Lasting {
    /// About the open request: gone once another request or screen is shown.
    While { generation: u64, screen: Screen },
    /// Gone this many seconds after it is first drawn.
    For { seconds: f64, shown_at: Option<f64> },
}

/// How long a passing status message stays.
pub const STATUS_SECONDS: f64 = 6.0;

impl State {
    /// The status bar's message at `now`, dropping it once it no longer applies: another
    /// request or screen for a message about the request, its time for a passing one.
    pub fn status_line(&mut self, now: f64) -> Option<&StatusLine> {
        let (generation, screen) = (self.generation, self.screen);
        if !self.status.as_mut()?.applies(generation, screen, now) {
            self.status = None;
        }
        self.status.as_ref()
    }

    /// Seconds since a send started, while one runs.
    pub fn sending_for(&mut self, now: f64) -> Option<f64> {
        let execution = self.execution.as_mut()?;
        Some(now - *execution.shown_at.get_or_insert(now))
    }
}

/// Why a send went nowhere: the request could not be prepared. `unresolved` names the
/// variables nothing defines, so the response pane can offer to define them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotSent {
    pub message: String,
    pub unresolved: Vec<String>,
    /// A person must sign in (OAuth 2.0), so the pane offers Sign in.
    pub sign_in: bool,
}

impl From<ExecuteError> for NotSent {
    fn from(error: ExecuteError) -> Self {
        let unresolved = match &error {
            ExecuteError::Unresolved(names) => names.clone(),
            ExecuteError::Invalid(_)
            | ExecuteError::Script(_)
            | ExecuteError::Token(_)
            | ExecuteError::Denied(_)
            | ExecuteError::SignIn { .. }
            | ExecuteError::Store(_) => Vec::new(),
        };
        Self {
            sign_in: matches!(error, ExecuteError::SignIn { .. }),
            message: format!("Not sent: {error}"),
            unresolved,
        }
    }
}

/// A finished filter run.
#[derive(Debug)]
pub struct Filtered {
    shown: u64,
    query: String,
    /// `None` when the run failed before parsing finished.
    document: Option<crate::viewer::Document>,
    result: Result<crate::viewer::Filtered, String>,
}

/// All UI state. Kept apart from the bridge and store so drawing can borrow it freely.
pub struct State {
    pub settings: AppSettings,
    pub collections: Vec<Collection>,
    /// Where the collections are files.
    pub collections_folder: PathBuf,
    /// Why that folder could not be read, when it could not; nothing is written to it.
    pub folder_error: Option<String>,
    /// Whether the globals' values are written to `globals.yaml`.
    pub globals_shared: bool,
    /// The open request changed on disk while it had unsaved edits.
    pub disk_change: Option<DiskChange>,
    /// The Variables screen's scope changed on disk while it had unsaved rows.
    pub variables_changed_on_disk: bool,
    pub collection: Option<CollectionId>,
    pub tree: Option<TreeView>,
    pub selected: Option<NodeId>,
    pub editor: Option<EditorPane>,
    body_editors: BTreeMap<RequestId, crate::body_editor::State>,
    pub saver: Saver,
    pub response: ResponsePane,
    pub layout: WorkspaceLayout,
    pub dialog: Option<Dialog>,
    status: Option<StatusLine>,
    pub screen: Screen,
    pub environments: Vec<Environment>,
    pub active_environment: Option<EnvironmentId>,
    /// Variables the open request resolves against, with provenance.
    pub snapshot: Option<Snapshot>,
    pub snapshot_error: Option<String>,
    snapshot_generation: u64,
    pub inspect: Option<Inspection>,
    pub variables: VariablesScreen,
    pub history: HistoryScreen,
    pub settings_screen: SettingsScreen,
    pub mocks: crate::mock_screen::MockScreen,
    pub load: crate::load_screen::LoadScreen,
    pub run: crate::run_screen::RunScreen,
    /// Bumped by every navigation; results of older work are ignored.
    pub generation: u64,
    tree_generation: u64,
    autosave_due: Option<f64>,
    pending_send: Option<SendAttempt>,
    execution: Option<Execution>,
    guard: Option<Guard>,
    close: CloseState,
    restore: Option<RequestId>,
    started: bool,
    /// A reviewed Postman export waiting for its destination.
    postman: Option<PostmanExport>,
    /// Text to put on the clipboard at the end of this frame.
    pub clipboard: Option<String>,
    /// Focus and select the request URL on the next frame (Cmd/Ctrl+L).
    pub focus_url: bool,
    /// The sidebar filter as typed (see `filter::Query`).
    pub sidebar_filter: String,
    /// The header logo, uploaded on first use.
    pub logo: Option<egui::TextureHandle>,
    /// Requests opened recently, newest first (the palette lists them first).
    pub recent: Vec<RequestId>,
    pub appearance: Appearance,
    pub actions: Vec<Action>,
}

pub struct ImposterApp {
    bridge: Bridge<Message>,
    store: Option<Store>,
    db: StoreHandle,
    pub state: State,
    window: Option<WindowState>,
    first_frame: Option<std::time::Instant>,
    /// Scripted file dialog answers (tests); `None` opens native dialogs.
    file_answers: Option<VecDeque<Option<PathBuf>>>,
    /// Opens sign-in URLs in place of the system browser, for tests.
    browser: Option<Arc<ScriptedBrowser>>,
    smoke: Option<SmokeTest>,
    /// The appearance last installed in egui, to reinstall only on a change.
    applied: Option<Appearance>,
    /// The collections folder being watched; replaced when the folder is.
    watching: Option<imposter_app::watch::Watching>,
    /// Whether the window had focus last frame, to check the folder when it comes back.
    focused: Option<bool>,
    autosave_held: bool,
}

impl ImposterApp {
    pub fn new(ctx: &egui::Context, store: Store) -> std::io::Result<Self> {
        ctx.set_fonts(theme::fonts());
        theme::apply(
            ctx,
            theme::ThemeChoice::default(),
            theme::Density::default(),
        );
        let repaint = ctx.clone();
        let bridge = Bridge::new(move || repaint.request_repaint())?;
        let db = store.handle();
        let mut app = Self {
            bridge,
            db,
            store: Some(store),
            state: State {
                settings: AppSettings::default(),
                collections: Vec::new(),
                collections_folder: PathBuf::new(),
                folder_error: None,
                globals_shared: true,
                disk_change: None,
                variables_changed_on_disk: false,
                collection: None,
                tree: None,
                selected: None,
                editor: None,
                body_editors: BTreeMap::new(),
                saver: Saver::default(),
                response: ResponsePane::default(),
                layout: WorkspaceLayout::default(),
                dialog: None,
                status: Some(StatusLine {
                    text: "Starting…".into(),
                    tone: Tone::Muted,
                    // Until startup finishes and clears it.
                    lasting: Lasting::For {
                        seconds: f64::INFINITY,
                        shown_at: None,
                    },
                }),
                screen: Screen::Requests,
                environments: Vec::new(),
                active_environment: None,
                snapshot: None,
                snapshot_error: None,
                snapshot_generation: 0,
                inspect: None,
                variables: VariablesScreen::default(),
                history: HistoryScreen::default(),
                settings_screen: SettingsScreen::default(),
                mocks: crate::mock_screen::MockScreen::default(),
                load: crate::load_screen::LoadScreen::default(),
                run: crate::run_screen::RunScreen::default(),
                generation: 0,
                tree_generation: 0,
                autosave_due: None,
                pending_send: None,
                execution: None,
                guard: None,
                close: CloseState::Open,
                restore: None,
                started: false,
                postman: None,
                clipboard: None,
                focus_url: false,
                sidebar_filter: String::new(),
                logo: None,
                recent: Vec::new(),
                appearance: Appearance::default(),
                actions: Vec::new(),
            },
            window: None,
            first_frame: Some(std::time::Instant::now()),
            file_answers: None,
            browser: None,
            smoke: None,
            applied: None,
            watching: None,
            focused: None,
            autosave_held: false,
        };
        app.state.response.clear();
        let db = app.db.clone();
        app.bridge.spawn(move |_| async move {
            let upgrade_warning = upgrade_environment_files(&db).await;
            let result = db
                .call(move |db| {
                    Ok(Startup {
                        settings: kv::app_settings(db)?,
                        collections: collections::collections(db)?,
                        environments: environments::environments(db)?,
                        active_environment: environments::active_environment(db)?,
                        last: kv::get(db, Table::UiState, LAST_KEY)?.unwrap_or_default(),
                        // A convenience list: an unreadable one starts empty rather than failing.
                        recent: kv::get(db, Table::UiState, RECENT_KEY)
                            .ok()
                            .flatten()
                            .unwrap_or_default(),
                        // A preference too: unreadable means the defaults.
                        appearance: kv::get(db, Table::UiState, APPEARANCE_KEY)
                            .ok()
                            .flatten()
                            .unwrap_or_default(),
                        layout: kv::get(db, Table::UiState, LAYOUT_KEY)?.unwrap_or(Value::Null),
                        draft: kv::get(db, Table::UiState, DRAFT_KEY)?.flatten(),
                        // A convenience: unreadable means the defaults.
                        load_form: kv::get(db, Table::UiState, LOAD_KEY)
                            .ok()
                            .flatten()
                            .unwrap_or_default(),
                        folder: db.folder(),
                        folder_error: db.folder_error(),
                        upgrade_warning,
                        globals_shared: environments::globals_shared(db),
                    })
                })
                .await;
            Message::Started(result.map(Box::new).map_err(failure))
        });
        Ok(app)
    }

    pub fn bridge(&self) -> &Bridge<Message> {
        &self.bridge
    }

    pub fn store(&self) -> &StoreHandle {
        &self.db
    }

    pub fn close_state(&self) -> CloseState {
        self.state.close
    }

    pub fn is_started(&self) -> bool {
        self.state.started
    }

    /// Send `GET url` as an unsaved draft once started, then close the app; the outcome lands
    /// in `report`. Used by the packaged-binary smoke test.
    pub fn smoke_test(&mut self, url: String, report: Arc<OnceLock<SmokeResult>>) {
        self.smoke = Some(SmokeTest {
            url,
            sent: false,
            result: report,
        });
        self.start_smoke();
    }

    fn start_smoke(&mut self) {
        let Some(smoke) = &mut self.smoke else {
            return;
        };
        if smoke.sent || !self.state.started {
            return;
        }
        smoke.sent = true;
        let mut request = Request::default();
        request.template.name = "Smoke test".into();
        request.template.url.clone_from(&smoke.url);
        self.load_editor(&request);
        self.send();
    }

    fn finish_smoke(&mut self, result: SmokeResult) {
        let Some(smoke) = self.smoke.take() else {
            return;
        };
        let _ = smoke.result.set(result);
        // The draft was only a vehicle; closing must not ask about it.
        self.state.editor = None;
        self.request_close();
    }

    /// Answer the next file dialogs with these paths (`None`: cancelled) instead of opening
    /// native dialogs, which tests cannot drive. Multi-file dialogs take one answer per file
    /// until a `None`.
    pub fn script_file_dialogs(&mut self, answers: impl IntoIterator<Item = Option<PathBuf>>) {
        self.file_answers
            .get_or_insert_with(VecDeque::new)
            .extend(answers);
    }

    /// Open sign-in URLs with `open` instead of the system browser, which tests cannot
    /// drive; it plays the browser and the person signing in.
    pub fn script_browser(
        &mut self,
        open: impl Fn(&str) -> std::io::Result<()> + Send + Sync + 'static,
    ) {
        self.browser = Some(Arc::new(open));
    }

    /// The system browser, or the one a test set.
    fn browser(&self) -> imposter_app::oauth::OpenBrowser {
        match &self.browser {
            Some(open) => {
                let open = open.clone();
                Box::new(move |url: &str| open(url))
            }
            None => Box::new(|url: &str| open::that_detached(url)),
        }
    }

    /// Show a file dialog in the background; `done` turns the chosen paths (none when
    /// cancelled) into a message.
    fn pick<M>(&mut self, dialog: FileDialog, done: M)
    where
        M: FnOnce(Vec<PathBuf>) -> Message + Send + 'static,
    {
        if let Some(answers) = &mut self.file_answers {
            let mut paths = Vec::new();
            match dialog {
                FileDialog::OpenMany { .. } => {
                    while let Some(Some(path)) = answers.pop_front() {
                        paths.push(path);
                    }
                }
                FileDialog::Open { .. } | FileDialog::Save { .. } | FileDialog::Folder { .. } => {
                    paths.extend(answers.pop_front().flatten());
                }
            }
            self.bridge.spawn(move |_| async move { done(paths) });
            return;
        }
        self.bridge.spawn(move |_| async move {
            let paths = match dialog {
                FileDialog::Open { title, filter } => {
                    let mut builder = rfd::AsyncFileDialog::new().set_title(title);
                    if let Some((label, extensions)) = filter {
                        builder = builder.add_filter(label, extensions);
                    }
                    builder
                        .pick_file()
                        .await
                        .into_iter()
                        .map(|file| file.path().to_owned())
                        .collect()
                }
                FileDialog::Folder { title } => rfd::AsyncFileDialog::new()
                    .set_title(title)
                    .set_can_create_directories(true)
                    .pick_folder()
                    .await
                    .into_iter()
                    .map(|folder| folder.path().to_owned())
                    .collect(),
                FileDialog::OpenMany { title } => rfd::AsyncFileDialog::new()
                    .set_title(title)
                    .add_filter("JSON", &["json"])
                    .pick_files()
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .map(|file| file.path().to_owned())
                    .collect(),
                FileDialog::Save {
                    title,
                    name,
                    filter,
                } => {
                    let mut builder = rfd::AsyncFileDialog::new()
                        .set_title(title)
                        .set_file_name(name);
                    if let Some((label, extension)) = filter {
                        builder = builder.add_filter(label, &[extension]);
                    }
                    builder
                        .save_file()
                        .await
                        .into_iter()
                        .map(|file| file.path().to_owned())
                        .collect()
                }
            };
            done(paths)
        });
    }

    /// Run one database command in the background and turn its result into a message.
    fn task<T, F, M>(&self, work: F, done: M)
    where
        T: Send + 'static,
        F: FnOnce(&store::Tx<'_>) -> Result<T, StoreError> + Send + 'static,
        M: FnOnce(Result<T, StoreError>) -> Message + Send + 'static,
    {
        let db = self.db.clone();
        self.bridge
            .spawn(move |_| async move { done(db.call(work).await) });
    }

    fn write_ui_state(&self, key: &'static str, value: Value) {
        let db = self.db.clone();
        self.bridge.spawn(move |_| async move {
            if let Err(error) = db
                .call(move |tx| kv::set(tx, Table::UiState, key, &value))
                .await
            {
                tracing::warn!(%error, key, "saving UI state failed");
            }
            Message::Done
        });
    }

    fn remember_selection(&self) {
        let last = Last {
            collection_id: self.state.collection,
            request_id: self.state.editor.as_ref().and_then(|pane| pane.editor.id()),
        };
        self.write_ui_state(LAST_KEY, serde_json::to_value(last).unwrap_or(Value::Null));
    }

    // ---- messages -------------------------------------------------------------------------

    fn apply(&mut self, message: Message) {
        match message {
            Message::Filtered(pane, done) => self.pane(pane).filtered(*done),
            Message::MocksLoaded(result) => self.mocks_loaded(result),
            Message::MocksSaved { config, result } => self.mocks_saved(config, result),
            Message::MockListening {
                generation,
                address,
            } => {
                if generation == self.state.mocks.generation
                    && let Some(run) = &mut self.state.mocks.run
                {
                    run.address = Some(address);
                }
            }
            Message::MockLog { generation, entry } => {
                if generation == self.state.mocks.generation {
                    self.state.mocks.logged(*entry);
                }
            }
            Message::LoadFinished { generation, result } => self.load_finished(generation, result),
            Message::RunFinished { generation, result } => self.run_finished(generation, result),
            Message::MockStopped { generation, result } => {
                if generation == self.state.mocks.generation {
                    self.state.mocks.run = None;
                    self.state.mocks.notice = result.err();
                }
            }
            Message::Done | Message::FolderPicked(None) => {}
            Message::FolderChanged => self.reload_folder(),
            Message::FolderReloaded(result) => match result {
                Ok(reloaded) => self.folder_reloaded(*reloaded),
                Err(error) => self.status_for(
                    &format!("The collections folder could not be read again: {error}"),
                    Tone::Error,
                    STATUS_SECONDS,
                ),
            },
            Message::TookTheirs(result) => match result {
                Ok(pair) => {
                    let (copy, theirs) = *pair;
                    self.reload_editor(&theirs);
                    self.reload_tree();
                    self.status(&format!("Your edits are kept as {}", copy.template.name));
                }
                Err(error) => self.error("Your edits could not be kept beside it", error),
            },
            Message::Started(Ok(startup)) => {
                self.started(*startup);
                self.start_smoke();
            }
            Message::FolderPicked(Some(folder)) => {
                if folder != self.state.collections_folder {
                    self.navigate(Navigation::SwitchFolder(folder));
                }
            }
            Message::GlobalsShared(result) => match result {
                Ok(share) => {
                    self.state.globals_shared = share;
                    if self.state.variables.scope == Scope::Global {
                        self.load_variables(Scope::Global);
                    }
                    self.load_snapshot();
                    self.status(if share {
                        "Global values are shared in globals.yaml"
                    } else {
                        "Global values stay on this computer; globals.yaml lists the names"
                    });
                }
                Err(error) => self.error("Sharing not changed", error),
            },
            Message::FolderSwitched(result) => match result {
                Ok(switched) => self.folder_switched(*switched),
                Err(error) => self.error("Cannot use that collections folder", error),
            },
            Message::Started(Err(error)) => {
                self.state.started = true;
                if self.smoke.is_some() {
                    return self.finish_smoke(Err(format!("Cannot load your data: {error}")));
                }
                self.error("Cannot load your data", error);
            }
            Message::Collections {
                select,
                result: Ok(collections),
            } => {
                self.state.collections = collections;
                let known = |id: &CollectionId| self.state.collections.iter().any(|c| c.id == *id);
                let target = select
                    .filter(known)
                    .or(self.state.collection.filter(known))
                    .or_else(|| self.state.collections.first().map(|c| c.id));
                if let Some(id) = target {
                    self.switch_collection(id);
                } else {
                    self.state.collection = None;
                    self.state.tree = None;
                }
            }
            Message::Tree {
                generation,
                result: Ok(tree),
            } => {
                if generation != self.state.tree_generation {
                    return;
                }
                self.state.tree = tree.map(TreeView::build);
                if let Some(id) = self.state.restore.take()
                    && self.state.editor.is_none()
                    && self
                        .state
                        .tree
                        .as_ref()
                        .is_some_and(|t| t.request(id).is_some())
                {
                    self.open(id);
                }
            }
            Message::Opened {
                generation,
                result: Ok(found),
            } => {
                if generation != self.state.generation {
                    return;
                }
                match found.map(|request| *request) {
                    Some(request) => {
                        let request = request
                            .id
                            .and_then(|id| self.state.saver.pending(id).cloned())
                            .unwrap_or(request);
                        self.load_editor(&request);
                    }
                    None => self.status("That request no longer exists"),
                }
            }
            Message::Duplicated { generation, result } => match result {
                Ok(request) => {
                    if generation == self.state.generation {
                        self.state.generation += 1;
                        self.load_editor(&request);
                    }
                    self.reload_tree();
                }
                Err(error) => self.error("Cannot duplicate request", error),
            },
            Message::Created {
                result: Ok(request),
            } => {
                self.state.generation += 1;
                self.load_editor(&request);
                self.reload_tree();
            }
            Message::Saved { id, result } => self.saved(id, result),
            Message::DraftSaved { generation, result } => self.draft_saved(generation, result),
            Message::SendPrepared(result) => self.send_prepared(result),
            Message::Executed { generation, result } => self.executed(generation, result),
            Message::StreamEvents { generation, events } => {
                if generation == self.state.generation && self.state.execution.is_some() {
                    let live = &mut self.state.response.live_events;
                    let room = imposter_app::core::sse::MAX_EVENTS.saturating_sub(live.len());
                    live.extend(events.into_iter().take(room));
                }
            }
            Message::Runs { generation, result } => {
                if generation == self.state.generation {
                    match result {
                        Ok(runs) => self.state.response.runs = runs,
                        Err(error) => {
                            self.state.response.notice = Some((
                                format!("Response history could not be loaded: {error}"),
                                Tone::Error,
                            ));
                        }
                    }
                }
            }
            Message::Run { generation, result } => {
                if generation == self.state.generation {
                    match result {
                        Ok(Some(record)) => {
                            let limit = self.state.appearance.preview_limit;
                            let sent = crate::viewer::sent_request(&record, limit).as_text();
                            self.state.response.show(record.response, limit);
                            self.state.response.sent = Some(sent);
                        }
                        Ok(None) => self.status("That run is no longer in history"),
                        Err(error) => self.error("History could not be loaded", error),
                    }
                }
            }
            Message::Changed {
                reload_collections,
                result: Ok(()),
            } => {
                if reload_collections {
                    self.reload_collections(None);
                } else {
                    self.reload_tree();
                }
            }
            Message::Snapshot { generation, result } => {
                if generation == self.state.snapshot_generation {
                    match result {
                        Ok(snapshot) => {
                            self.state.snapshot = Some(*snapshot);
                            self.state.snapshot_error = None;
                        }
                        Err(_) => {
                            self.state.snapshot_error =
                                Some("Variable definitions could not be loaded".into());
                        }
                    }
                }
            }
            Message::Environments { select, result } => match result {
                Ok((environments, active)) => {
                    self.state.environments = environments;
                    self.state.active_environment = active;
                    if let Some(scope) = select {
                        self.load_variables(scope);
                    } else if let Scope::Environment(id) = self.state.variables.scope
                        && !self.state.environments.iter().any(|e| e.id == id)
                    {
                        self.load_variables(Scope::Global);
                    }
                    self.load_snapshot();
                }
                Err(error) => self.error("Environment operation failed", error),
            },
            Message::VariablesLoaded { scope, result } => self.variables_loaded(scope, result),
            Message::CookiesLoaded { scope, result } => {
                let screen = &mut self.state.variables;
                match result {
                    Ok(cookies) if scope == screen.scope => screen.cookies = cookies,
                    Ok(_) => {}
                    Err(error) => self.request_status(
                        &format!("Cookies could not be loaded: {error}"),
                        Tone::Error,
                    ),
                }
            }
            Message::VariablesSaved { scope, result } => self.variables_saved(scope, result),
            Message::ValueChosen {
                scope,
                name,
                result,
            } => self.value_chosen(scope, &name, result),
            Message::CapturesWritten {
                scopes,
                names,
                result,
            } => self.captures_written(&scopes, &names, result),
            Message::HistoryPage { generation, result } => self.history_page(generation, result),
            Message::HistoryUsage(result) => match result {
                Ok(usage) => self.state.history.usage = Some(usage),
                Err(error) => tracing::warn!(%error, "reading the history usage failed"),
            },
            Message::HistoryRecord { id, result } => {
                if self.state.history.selected == Some(id) {
                    match result {
                        Ok(Some(record)) => {
                            let limit = self.state.appearance.preview_limit;
                            let history = &mut self.state.history;
                            history.request = Some(crate::viewer::sent_request(&record, limit));
                            history.response.show(record.response.clone(), limit);
                            history.record = Some(*record);
                        }
                        Ok(None) => {
                            self.state.history.status = Some((
                                "That execution is no longer in history".into(),
                                Tone::Warning,
                            ));
                        }
                        Err(error) => {
                            self.state.history.status =
                                Some((format!("History unavailable: {error}"), Tone::Error));
                        }
                    }
                }
            }
            Message::Flushed(Ok(())) => self.state.close = CloseState::Ready,
            Message::Flushed(Err(error)) => {
                self.state.close = CloseState::Open;
                self.state.dialog = Some(Dialog::Confirm {
                    title: "Changes could not be saved".into(),
                    message: format!("{error}\nClose anyway and discard them, or cancel to retry."),
                    confirm: "Discard and close".into(),
                    purpose: ConfirmPurpose::DiscardOnClose,
                });
            }
            Message::PathChecked { path, exists } => {
                self.state.settings_screen.paths.insert(path, Some(exists));
            }
            Message::FilePicked { target, path } => {
                if let Some(path) = path {
                    self.file_picked(target, &path);
                }
            }
            Message::ResultPicked(path) => {
                if let Some(path) = path {
                    let file = path.file_name().map_or_else(
                        || path.display().to_string(),
                        |n| n.to_string_lossy().into(),
                    );
                    self.bridge.spawn(move |_| async move {
                        let result = transfer::read_result(path).await;
                        Message::ResultRead { file, result }
                    });
                }
            }
            Message::ResultRead { file, result } => match result {
                Ok(result) => {
                    let history = &mut self.state.history;
                    history.selected = None;
                    history.record = None;
                    history.tab = HistoryTab::Response;
                    history.status = None;
                    history.opened = Some(OpenedResult {
                        file,
                        document: result,
                        step: 0,
                    });
                    show_result_step(history, self.state.appearance.preview_limit);
                }
                Err(error) => {
                    self.state.history.status =
                        Some((format!("Cannot open {file}: {error}"), Tone::Error));
                }
            },
            Message::ImportPicked(path) => {
                if let Some(path) = path {
                    self.bridge.spawn(move |_| async move {
                        let result = transfer::detect(path.clone()).await.map_err(failure);
                        Message::ImportDetected { path, result }
                    });
                }
            }
            Message::ImportDetected { path, result } => match result {
                Ok(kind) if kind.takes_companions() => {
                    self.state.dialog = Some(Dialog::Companions { path });
                }
                Ok(_) => self.read_import(path, Vec::new()),
                Err(error) => self.error("Import failed", error),
            },
            Message::CompanionsPicked { path, companions } => self.read_import(path, companions),
            Message::ImportPreviewed(Ok(preview)) => {
                self.state.dialog = Some(Dialog::review_import(preview));
            }
            Message::ImportPreviewed(Err(error)) | Message::Imported(Err(error)) => {
                self.error("Import failed", error);
            }
            Message::Imported(Ok(id)) => self.imported(id),
            Message::BodySavePicked { path, bytes, cut } => {
                if let Some(path) = path {
                    self.bridge.spawn(move |_| async move {
                        let result = transfer::write_file(path.clone(), bytes).await;
                        Message::BodySaved {
                            result: result.map(|()| path).map_err(|error| error.to_string()),
                            cut,
                        }
                    });
                }
            }
            Message::BodySaved { result, cut } => match result {
                Ok(path) => {
                    let file = path.file_name().map_or_else(
                        || path.display().to_string(),
                        |name| name.to_string_lossy().into_owned(),
                    );
                    let cut = if cut { " (cut when captured)" } else { "" };
                    self.status(&format!("Saved the body to {file}{cut}"));
                }
                Err(error) => self.error("Couldn't save the body", error),
            },
            Message::NativeExportPicked { scope, path } => {
                if let Some(path) = path {
                    let db = self.db.clone();
                    self.bridge.spawn(move |_| async move {
                        let result = transfer::export_native(&db, *scope, path.clone()).await;
                        Message::Exported(result.map(|()| path).map_err(failure))
                    });
                }
            }
            Message::PostmanReady(Ok(export)) => {
                let warnings = export.warnings.join("\n");
                self.state.postman = Some(*export);
                if warnings.is_empty() {
                    self.pick_postman_destination();
                } else {
                    self.state.dialog = Some(Dialog::Confirm {
                        title: "Postman export limitations".into(),
                        message: warnings,
                        confirm: "Export".into(),
                        purpose: ConfirmPurpose::PostmanExport,
                    });
                }
            }
            Message::PostmanExportPicked(path) => {
                if let (Some(path), Some(export)) = (path, self.state.postman.take()) {
                    self.bridge.spawn(move |_| async move {
                        let result =
                            transfer::write_postman(export.document, export.data, path.clone())
                                .await;
                        Message::Exported(result.map(|()| path).map_err(failure))
                    });
                }
            }
            Message::PostmanReady(Err(error)) | Message::Exported(Err(error)) => {
                self.error("Export failed", error);
            }
            Message::SettingsLoaded(result) => self.settings_loaded(result),
            Message::Curl(Ok((command, host_identities))) => {
                self.state.clipboard = Some(command);
                if host_identities {
                    self.status(executor::CURL_IDENTITY_NOTICE);
                } else {
                    self.status("Copied as curl");
                }
            }
            Message::Curl(Err(error)) => self.error("Copy as curl failed", error),
            Message::Token {
                generation,
                result,
                got,
            } => {
                if generation != self.state.generation {
                    return;
                }
                if got && result.is_ok() {
                    self.request_status("Got a new token", Tone::Ok);
                }
                if let Some(pane) = &mut self.state.editor {
                    pane.token.busy = false;
                    pane.token.signing_in = None;
                    pane.token.state = Some(result);
                }
            }
            Message::RequestIndex(Ok(index)) => {
                // Requests deleted since they were opened leave the recent list.
                let before = self.state.recent.len();
                self.state
                    .recent
                    .retain(|id| index.iter().any(|r| r.id == *id));
                if self.state.recent.len() != before {
                    self.write_recent();
                }
                if let Some(Dialog::Palette(palette)) = &mut self.state.dialog
                    && palette.mode != crate::palette::Mode::RunTarget
                {
                    palette.recent.clone_from(&self.state.recent);
                    palette.index = Some(index);
                }
            }
            Message::RequestIndex(Err(error)) => {
                tracing::warn!(%error, "loading the request index failed");
            }
            Message::RunTargets(result) => {
                if let Some(Dialog::Palette(palette)) = &mut self.state.dialog
                    && palette.mode == crate::palette::Mode::RunTarget
                {
                    palette.targets = Some(result.unwrap_or_else(|error| {
                        tracing::warn!(%error, "loading run targets failed");
                        Vec::new()
                    }));
                }
            }
            Message::SettingsSaved { form, result } => self.settings_saved(form, result),
            Message::Exported(Ok(path)) => {
                self.state.dialog = Some(Dialog::info(
                    "Export complete",
                    format!("Saved {}", path.display()),
                ));
            }
            Message::Collections {
                result: Err(error), ..
            }
            | Message::Tree {
                result: Err(error), ..
            }
            | Message::Opened {
                result: Err(error), ..
            }
            | Message::Created { result: Err(error) }
            | Message::Changed {
                result: Err(error), ..
            } => {
                self.error("Collection operation failed", error);
                self.reload_tree();
            }
        }
    }

    fn started(&mut self, startup: Startup) {
        let state = &mut self.state;
        state.started = true;
        state.settings = startup.settings;
        state.layout = WorkspaceLayout::from_stored(&startup.layout);
        state.status = None;
        state.environments = startup.environments;
        state.active_environment = startup.active_environment;
        state.recent = startup.recent;
        state.appearance = startup.appearance;
        state.load.form = startup.load_form;
        state.collections_folder = startup.folder;
        state.folder_error = startup.folder_error;
        state.globals_shared = startup.globals_shared;
        self.watch_folder();
        if let Some(draft) = startup.draft {
            self.load_editor(&draft);
            self.request_status("Restored the draft you left open", Tone::Muted);
        } else {
            self.state.restore = startup.last.request_id;
        }
        self.state.collections = startup.collections;
        let target = startup
            .last
            .collection_id
            .filter(|id| self.state.collections.iter().any(|c| c.id == *id))
            .or_else(|| self.state.collections.first().map(|c| c.id));
        self.state.collection = target;
        if let Some(id) = target {
            self.load_tree(id);
        }
        if let Some(error) = self.state.folder_error.clone() {
            self.status_for(
                &format!(
                    "The collections folder could not be read; nothing is written to it: {error}"
                ),
                Tone::Error,
                STATUS_SECONDS * 4.0,
            );
        } else if let Some(warning) = startup.upgrade_warning {
            self.status_for(&warning, Tone::Warning, STATUS_SECONDS * 4.0);
        }
    }

    /// Show the collections of the folder just switched to; the open request was another
    /// folder's, so the editor starts empty.
    fn folder_switched(&mut self, switched: Switched) {
        self.clear_editor();
        let state = &mut self.state;
        state.collections_folder = switched.folder;
        state.folder_error = switched.folder_error;
        state.globals_shared = switched.globals_shared;
        self.watch_folder();
        let state = &mut self.state;
        state.collections = switched.collections;
        state.environments = switched.environments;
        state.active_environment = switched.active_environment;
        state.tree = None;
        state.variables.loaded = false;
        state.collection = state.collections.first().map(|c| c.id);
        if let Some(id) = state.collection {
            self.load_tree(id);
        }
        if self.state.screen == Screen::Variables {
            self.load_variables(Scope::Global);
        }
        match self.state.folder_error.clone() {
            Some(error) => self.status_for(
                &format!(
                    "The collections folder could not be read; nothing is written to it: {error}"
                ),
                Tone::Error,
                STATUS_SECONDS * 4.0,
            ),
            None => {
                if let Some(warning) = switched.upgrade_warning {
                    self.status_for(&warning, Tone::Warning, STATUS_SECONDS * 4.0);
                } else {
                    self.status(&format!(
                        "Collections from {}",
                        self.state.collections_folder.display()
                    ));
                }
            }
        }
    }

    /// Watch the collections folder, replacing an earlier watch; changes arrive as
    /// `FolderChanged`. Without a watch the folder is still checked when the window gets
    /// focus.
    fn watch_folder(&mut self) {
        self.watching = None;
        let notify = self.bridge.notifier();
        match imposter_app::watch::watch(&self.state.collections_folder, move || {
            notify(Message::FolderChanged);
        }) {
            Ok(watching) => self.watching = Some(watching),
            Err(error) => tracing::warn!(%error, "the collections folder is not watched"),
        }
    }

    /// Stop watching the folder, so a test decides when it is read again.
    #[doc(hidden)]
    pub fn stop_watching(&mut self) {
        self.watching = None;
    }

    /// Read the collections folder again and show what changed on disk.
    pub fn reload_folder(&mut self) {
        let open = self.state.editor.as_ref().and_then(|p| p.editor.id());
        self.task(
            move |db| {
                let changes = files::reload(db)?;
                let open = match open {
                    Some(id) if changes.requests_changed.contains(&id) => {
                        collections::request(db, id)?
                    }
                    _ => None,
                };
                Ok(Box::new(Reloaded {
                    changes,
                    open,
                    collections: collections::collections(db)?,
                    environments: environments::environments(db)?,
                    active_environment: environments::active_environment(db)?,
                    globals_shared: environments::globals_shared(db),
                }))
            },
            |result| Message::FolderReloaded(result.map_err(failure)),
        );
    }

    fn folder_reloaded(&mut self, view: Reloaded) {
        let changes = view.changes;
        if let Some(error) = changes.error {
            self.state.folder_error = Some(error.clone());
            self.status_for(
                &format!(
                    "The collections folder does not read now; nothing is written to it: {error}"
                ),
                Tone::Error,
                STATUS_SECONDS * 4.0,
            );
            return;
        }
        if self.state.folder_error.take().is_some() {
            self.status("The collections folder reads again");
        }
        if changes.is_empty() {
            return;
        }
        let state = &mut self.state;
        state.globals_shared = view.globals_shared;
        if changes.environments_changed || !changes.scopes_changed.is_empty() {
            state.environments = view.environments;
            state.active_environment = view.active_environment;
        }
        if changes.collections_changed {
            state.collections = view.collections;
            if !state
                .collection
                .is_some_and(|id| state.collections.iter().any(|c| c.id == id))
            {
                state.collection = state.collections.first().map(|c| c.id);
                state.tree = None;
            }
            match state.collection {
                Some(id) => self.load_tree(id),
                None => self.state.tree = None,
            }
        }
        if let Some(pane) = &self.state.editor
            && let Some(id) = pane.editor.id()
        {
            let name = pane.editor.name().to_owned();
            let removed = changes.requests_removed.contains(&id);
            if removed || changes.requests_changed.contains(&id) {
                if self.is_dirty() {
                    self.state.disk_change = Some(DiskChange {
                        id,
                        name,
                        deleted: removed,
                    });
                    self.state.saver.hold(Some(id));
                } else if removed {
                    self.clear_editor();
                    self.status(&format!("{name} was deleted on disk"));
                } else if let Some(request) = &view.open {
                    self.reload_editor(request);
                    self.request_status(&format!("Reloaded {name}: changed on disk"), Tone::Muted);
                }
            }
        }
        let screen = &self.state.variables;
        if screen.loaded && changes.scopes_changed.contains(&screen.scope) {
            if screen.dirty() {
                self.state.variables_changed_on_disk = true;
            } else {
                self.load_variables(screen.scope);
            }
        }
        self.load_snapshot();
    }

    /// Show `request` as its file says now, on the same tab, keeping the response shown.
    fn reload_editor(&mut self, request: &Request) {
        if let Some(id) = request.id {
            self.state.saver.forget(id);
        }
        let editor = Editor::load(request);
        if let Ok(normalized) = editor.to_request() {
            self.state.saver.remember(&normalized);
        }
        let mut pane = EditorPane::new(editor);
        if let Some(previous) = self.state.editor.take() {
            pane.tab = previous.tab;
            pane.body_editor = previous.body_editor;
        }
        self.state.editor = Some(pane);
        self.state.disk_change = None;
        self.state.saver.hold(None);
        self.state.inspect = None;
        self.load_snapshot();
    }

    fn disk_choice(&mut self, choice: DiskChoice) {
        match choice {
            DiskChoice::ReloadVariables => {
                self.state.variables_changed_on_disk = false;
                let scope = self.state.variables.scope;
                self.load_variables(scope);
                return;
            }
            DiskChoice::KeepVariables => {
                self.state.variables_changed_on_disk = false;
                return;
            }
            _ => {}
        }
        let Some(change) = self.state.disk_change.clone() else {
            return;
        };
        match choice {
            DiskChoice::TakeTheirs => {
                let Some(edited) = self
                    .state
                    .editor
                    .as_ref()
                    .and_then(|p| p.editor.to_request().ok())
                else {
                    return;
                };
                let id = change.id;
                self.task(
                    move |db| {
                        let copy = ops::copy_beside(db, id, Some(edited.template), "your edits")?;
                        let theirs =
                            collections::request(db, id)?.ok_or(StoreError::NotFound("request"))?;
                        Ok(Box::new((copy, theirs)))
                    },
                    |result| Message::TookTheirs(result.map_err(failure)),
                );
            }
            DiskChoice::KeepMine => {
                self.state.disk_change = None;
                self.state.saver.hold(None);
                if self.state.settings.autosave {
                    self.pump_saves(Some(change.id));
                }
            }
            DiskChoice::KeepAsDraft => {
                self.state.disk_change = None;
                self.state.saver.hold(None);
                self.state.saver.forget(change.id);
                if let Some(pane) = &mut self.state.editor {
                    let identity = Request {
                        id: None,
                        folder_id: None,
                        ..pane.editor.identity().clone()
                    };
                    pane.editor.adopt_identity(&identity);
                }
                self.state.selected = None;
                self.status("Kept as a draft: Save puts it back in the collection");
            }
            DiskChoice::Close => {
                self.state.disk_change = None;
                self.state.saver.hold(None);
                self.clear_editor();
            }
            DiskChoice::ReloadVariables | DiskChoice::KeepVariables => {}
        }
    }

    /// A passing message that fades after [`STATUS_SECONDS`].
    fn status(&mut self, text: &str) {
        self.status_for(text, Tone::Muted, STATUS_SECONDS);
    }

    fn status_for(&mut self, text: &str, tone: Tone, seconds: f64) {
        self.state.status = Some(StatusLine {
            text: text.to_owned(),
            tone,
            lasting: Lasting::For {
                seconds,
                shown_at: None,
            },
        });
    }

    /// A message about the open request, kept while it stays open on this screen.
    fn request_status(&mut self, text: &str, tone: Tone) {
        self.state.status = Some(StatusLine {
            text: text.to_owned(),
            tone,
            lasting: Lasting::While {
                generation: self.state.generation,
                screen: self.state.screen,
            },
        });
    }

    fn error(&mut self, title: &str, message: impl Into<String>) {
        self.state.dialog = Some(Dialog::error(title, message));
    }

    // ---- loading --------------------------------------------------------------------------

    /// Store a collection's or folder's scripts, then reload what shows them.
    fn save_scripts(
        &mut self,
        target: crate::dialogs::ScriptTarget,
        scripts: imposter_app::core::model::Scripts,
    ) {
        use crate::dialogs::ScriptTarget;
        match target {
            ScriptTarget::Collection(id) => self.task(
                move |db| collections::set_collection_scripts(db, id, &scripts),
                |result| Message::Changed {
                    reload_collections: true,
                    result: result.map_err(failure),
                },
            ),
            ScriptTarget::Folder(id) => self.task(
                move |db| collections::set_folder_scripts(db, id, &scripts),
                |result| Message::Changed {
                    reload_collections: false,
                    result: result.map_err(failure),
                },
            ),
        }
    }

    fn reload_collections(&mut self, select: Option<CollectionId>) {
        self.task(collections::collections, move |result| {
            Message::Collections {
                select,
                result: result.map_err(failure),
            }
        });
    }

    fn load_tree(&mut self, id: CollectionId) {
        self.state.tree_generation += 1;
        let generation = self.state.tree_generation;
        self.task(
            move |db| collections::tree(db, id),
            move |result| Message::Tree {
                generation,
                result: result.map_err(failure),
            },
        );
    }

    fn reload_tree(&mut self) {
        if let Some(id) = self.state.collection {
            self.load_tree(id);
        }
    }

    fn load_runs(&mut self, request: RequestId) {
        let generation = self.state.generation;
        self.task(
            move |db| executions::page(db, Some(request), 0, 50),
            move |result| Message::Runs {
                generation,
                result: result.map_err(failure),
            },
        );
    }

    /// Put `request` in the editor; its normalized form becomes the saved baseline.
    fn load_editor(&mut self, request: &Request) {
        let editor = Editor::load(request);
        if let Ok(normalized) = editor.to_request() {
            self.state.saver.remember(&normalized);
        }
        self.state.selected = editor.id().map(NodeId::Request);
        let id = editor.id();
        self.retain_body_editor();
        let mut pane = EditorPane::new(editor);
        if let Some(body_editor) = id.and_then(|id| self.state.body_editors.remove(&id)) {
            pane.body_editor = body_editor;
        }
        self.state.editor = Some(pane);
        self.state.response.clear();
        self.state.inspect = None;
        self.load_snapshot();
        if let Some(id) = id {
            self.load_runs(id);
            self.remember_selection();
            if self.state.recent.first() != Some(&id) {
                crate::palette::remember(&mut self.state.recent, id);
                self.write_recent();
            }
        }
    }

    fn retain_body_editor(&mut self) {
        if let Some(pane) = &mut self.state.editor
            && let Some(id) = pane.editor.id()
            && (pane.body_editor.has_collapsed_folds() || pane.body_editor.find.find_open)
        {
            self.state
                .body_editors
                .insert(id, std::mem::take(&mut pane.body_editor));
        }
    }

    fn write_recent(&self) {
        let recent = serde_json::to_value(&self.state.recent).unwrap_or(Value::Null);
        self.write_ui_state(RECENT_KEY, recent);
    }

    fn clear_editor(&mut self) {
        if let Some(id) = self.state.editor.as_ref().and_then(|pane| pane.editor.id()) {
            self.state.saver.forget(id);
        }
        self.retain_body_editor();
        self.state.editor = None;
        self.state.selected = None;
        self.state.generation += 1;
        self.state.response.clear();
        self.remember_selection();
    }

    fn open(&mut self, id: RequestId) {
        self.state.generation += 1;
        let generation = self.state.generation;
        self.state.selected = Some(NodeId::Request(id));
        self.task(
            move |db| collections::request(db, id),
            move |result| Message::Opened {
                generation,
                result: result.map(|found| found.map(Box::new)).map_err(failure),
            },
        );
    }

    // ---- navigation and the unsaved-changes guard ---------------------------------------------

    fn is_dirty(&self) -> bool {
        self.state.editor.as_ref().is_some_and(|pane| {
            !pane.invalid.is_empty()
                || pane.editor.is_draft()
                || pane
                    .editor
                    .id()
                    .is_some_and(|id| self.state.saver.state(id) != SaveState::Saved)
        })
    }

    fn navigate(&mut self, next: Navigation) {
        if self.state.guard.is_some() {
            return;
        }
        if !self.is_dirty() {
            return self.perform(next);
        }
        let pane = self.state.editor.as_ref().expect("dirty implies an editor");
        let autosaving = self.state.settings.autosave && pane.invalid.is_empty();
        match pane.editor.id() {
            Some(id) if autosaving => {
                self.state.guard = Some(Guard {
                    next,
                    stage: GuardStage::Saving,
                });
                self.state.autosave_due = None;
                self.pump_saves(Some(id));
                self.check_guard_save(id);
            }
            _ => {
                let request = if pane.editor.name().is_empty() {
                    "Untitled request"
                } else {
                    pane.editor.name()
                }
                .to_owned();
                self.state.guard = Some(Guard {
                    next,
                    stage: GuardStage::Asking,
                });
                let draft = self.guard_draft();
                self.state.dialog = Some(Dialog::Guard {
                    request,
                    draft,
                    failed: None,
                });
            }
        }
    }

    /// For a draft in the editor: the collection Save would add it to.
    fn guard_draft(&self) -> Option<String> {
        self.state
            .editor
            .as_ref()
            .filter(|pane| pane.editor.is_draft())?;
        Some(
            self.state
                .collection
                .and_then(|id| self.state.collections.iter().find(|c| c.id == id))
                .map_or_else(|| "the selected collection".to_owned(), |c| c.name.clone()),
        )
    }

    fn perform(&mut self, next: Navigation) {
        match next {
            Navigation::Open(id) => self.open(id),
            Navigation::OpenIn {
                collection,
                request,
            } => {
                if self.state.collection == Some(collection) {
                    self.open(request);
                } else {
                    // The tree of the other collection opens it once loaded (`restore`).
                    self.clear_editor();
                    self.state.restore = Some(request);
                    self.switch_collection(collection);
                }
            }
            Navigation::Duplicate { id, edited } => {
                let db = self.db.clone();
                let generation = self.state.generation;
                self.bridge.spawn(move |_| async move {
                    Message::Duplicated {
                        generation,
                        result: ops::duplicate_request(&db, id, edited.map(|t| *t))
                            .await
                            .map(Box::new)
                            .map_err(failure),
                    }
                });
            }
            Navigation::SelectCollection(id) => self.switch_collection(id),
            Navigation::CreateRequest { folder, name } => {
                let Some(collection) = self.state.collection else {
                    return;
                };
                let db = self.db.clone();
                self.bridge.spawn(move |_| async move {
                    Message::Created {
                        result: ops::create_request(&db, collection, folder, name)
                            .await
                            .map(Box::new)
                            .map_err(failure),
                    }
                });
            }
            Navigation::CreateCollection(name) => {
                let db = self.db.clone();
                self.bridge.spawn(move |_| async move {
                    let result = db
                        .call(move |tx| {
                            collections::create_collection(tx, &name, "", &Variables::new())
                        })
                        .await;
                    match result {
                        Ok(created) => Message::Collections {
                            select: Some(created.id),
                            result: db.call(collections::collections).await.map_err(failure),
                        },
                        Err(error) => Message::Changed {
                            reload_collections: false,
                            result: Err(failure(error)),
                        },
                    }
                });
            }
            Navigation::Close => self.variables_navigate(VarTransition::Close),
            Navigation::SwitchFolder(folder) => {
                let db = self.db.clone();
                self.bridge.spawn(move |_| async move {
                    let result = async {
                        db.call(move |db| files::switch(db, &folder)).await?;
                        let upgrade_warning = upgrade_environment_files(&db).await;
                        db.call(move |db| {
                            Ok(Switched {
                                folder: db.folder(),
                                folder_error: db.folder_error(),
                                upgrade_warning,
                                globals_shared: environments::globals_shared(db),
                                collections: collections::collections(db)?,
                                environments: environments::environments(db)?,
                                active_environment: environments::active_environment(db)?,
                            })
                        })
                        .await
                    }
                    .await;
                    Message::FolderSwitched(result.map(Box::new).map_err(failure))
                });
            }
            Navigation::Import {
                preview,
                remove_unsupported,
            } => {
                let db = self.db.clone();
                self.bridge.spawn(move |_| async move {
                    let result = transfer::import(&db, *preview, remove_unsupported).await;
                    Message::Imported(result.map_err(failure))
                });
            }
            Navigation::Restore {
                request,
                status,
                response,
            } => {
                self.state.generation += 1;
                self.load_editor(&request);
                if let Some(response) = response {
                    let limit = self.state.appearance.preview_limit;
                    self.state.response.show(*response, limit);
                }
                self.state.screen = Screen::Requests;
                self.request_status(status, Tone::Muted);
            }
        }
    }

    /// Show collection `id`. A saved request from another collection leaves the editor.
    fn switch_collection(&mut self, id: CollectionId) {
        let other = self.state.editor.as_ref().is_some_and(|pane| {
            pane.editor.id().is_some() && pane.editor.identity().collection_id != Some(id)
        });
        if other {
            self.clear_editor();
        }
        if self.state.collection != Some(id) {
            self.state.tree = None;
        }
        self.state.collection = Some(id);
        self.load_tree(id);
        self.remember_selection();
    }

    /// Drop the pending navigation; a cancelled close leaves the window open.
    fn cancel_guard(&mut self) {
        if let Some(guard) = self.state.guard.take()
            && guard.next == Navigation::Close
        {
            self.state.close = CloseState::Open;
        }
    }

    fn guard_choice(&mut self, choice: GuardChoice) {
        if choice == GuardChoice::Cancel {
            return self.cancel_guard();
        }
        let Some(guard) = self.state.guard.take() else {
            return;
        };
        match choice {
            GuardChoice::Cancel => {}
            GuardChoice::Discard => {
                self.discard_editor_changes();
                self.perform(guard.next);
            }
            GuardChoice::Save => {
                self.state.guard = Some(Guard {
                    stage: GuardStage::Saving,
                    ..guard
                });
                self.save_current();
            }
        }
    }

    fn discard_editor_changes(&mut self) {
        let Some(pane) = &mut self.state.editor else {
            return;
        };
        if let Some(id) = pane.editor.id() {
            self.state.saver.discard(Some(id));
            if let Some(baseline) = self.state.saver.baseline(id).cloned() {
                let tab = pane.tab;
                let mut fresh = EditorPane::new(Editor::load(&baseline));
                fresh.tab = tab;
                fresh.body_editor = std::mem::take(&mut pane.body_editor);
                self.state.editor = Some(fresh);
            }
        } else {
            self.state.editor = None;
            self.state.response.clear();
        }
        self.state.autosave_due = None;
    }

    fn guard_failed(&mut self, error: String) {
        if let Some(guard) = &mut self.state.guard {
            guard.stage = GuardStage::Asking;
            let request = self
                .state
                .editor
                .as_ref()
                .map_or_else(String::new, |p| p.editor.name().to_owned());
            let draft = self.guard_draft();
            self.state.dialog = Some(Dialog::Guard {
                request,
                draft,
                failed: Some(error),
            });
        } else {
            self.error("Save failed", error);
        }
    }

    /// After a write of `id`, continue the guard if it was waiting for exactly that.
    fn check_guard_save(&mut self, id: RequestId) {
        let waiting = self
            .state
            .guard
            .as_ref()
            .is_some_and(|g| g.stage == GuardStage::Saving)
            && self.state.editor.as_ref().and_then(|p| p.editor.id()) == Some(id);
        if !waiting {
            return;
        }
        match self.state.saver.state(id) {
            SaveState::Saved => {
                let guard = self.state.guard.take().expect("checked above");
                self.perform(guard.next);
            }
            SaveState::Failed => {
                let error = self
                    .state
                    .saver
                    .failure(id)
                    .unwrap_or("Saving failed")
                    .to_owned();
                self.guard_failed(error);
            }
            SaveState::Dirty | SaveState::Saving => {}
        }
    }

    // ---- saving ---------------------------------------------------------------------------

    /// Explicit save of the editor: a draft is named and created, a request is written now.
    fn save_current(&mut self) {
        let Some(pane) = &self.state.editor else {
            return;
        };
        let Ok(request) = pane.editor.to_request() else {
            self.cancel_guard();
            return self.error(
                "Save failed",
                "Fix the highlighted request settings before saving.",
            );
        };
        if let Some(id) = request.id {
            self.state.saver.update(&request);
            self.state.autosave_due = None;
            self.pump_saves(Some(id));
            self.check_guard_save(id);
            return;
        }
        let Some(collection) = self.state.collection else {
            self.cancel_guard();
            self.state.dialog = Some(Dialog::info(
                "Save draft",
                "Select or create a collection first. Your draft is retained.",
            ));
            return;
        };
        let collection_name = self
            .state
            .collections
            .iter()
            .find(|c| c.id == collection)
            .map_or_else(String::new, |c| c.name.clone());
        if let Some(guard) = &mut self.state.guard {
            guard.stage = GuardStage::NamingDraft;
        }
        self.state.dialog = Some(Dialog::name(
            "Save to collection",
            &format!("Request name in {collection_name}:"),
            request.template.name.as_str(),
            NamePurpose::SaveDraft(collection),
        ));
    }

    fn save_draft(&mut self, collection: CollectionId, name: String) {
        let Some(Ok(request)) = self.state.editor.as_ref().map(|p| p.editor.to_request()) else {
            return;
        };
        if let Some(guard) = &mut self.state.guard {
            guard.stage = GuardStage::Saving;
        }
        let generation = self.state.generation;
        let db = self.db.clone();
        self.bridge.spawn(move |_| async move {
            Message::DraftSaved {
                generation,
                result: ops::save_draft(&db, request, collection, name)
                    .await
                    .map(Box::new)
                    .map_err(failure),
            }
        });
    }

    fn draft_saved(&mut self, generation: u64, result: Result<Box<Request>, Failure>) {
        match result.map(|saved| *saved) {
            Ok(saved) => {
                if generation == self.state.generation
                    && let Some(pane) = &mut self.state.editor
                {
                    pane.editor.adopt_identity(&saved);
                    if let Ok(current) = pane.editor.to_request() {
                        self.state.saver.remember(&saved);
                        self.state.saver.update(&current);
                    }
                    self.state.selected = saved.id.map(NodeId::Request);
                    self.write_ui_state(DRAFT_KEY, Value::Null);
                    self.remember_selection();
                }
                self.reload_tree();
                if self
                    .state
                    .guard
                    .as_ref()
                    .is_some_and(|g| g.stage == GuardStage::Saving)
                {
                    let guard = self.state.guard.take().expect("checked above");
                    self.perform(guard.next);
                }
            }
            Err(error) => self.guard_failed(error),
        }
    }

    /// Start the next serialized write: only `only`, or any pending request.
    fn pump_saves(&mut self, only: Option<RequestId>) {
        if let Some((id, snapshot)) = self.state.saver.next_write(only) {
            let template = snapshot.template;
            self.task(
                move |db| collections::update_request(db, id, &template),
                move |result| Message::Saved {
                    id,
                    result: result.map_err(failure),
                },
            );
        }
    }

    fn saved(&mut self, id: RequestId, result: Result<(), Failure>) {
        // Why a save failed (a file changed on disk, a folder that cannot be written) is
        // longer than the Save word: the status line says it while the request is open.
        if let Err(error) = &result
            && self.state.editor.as_ref().and_then(|p| p.editor.id()) == Some(id)
        {
            self.request_status(&format!("Not saved: {error}"), Tone::Error);
        }
        self.state.saver.finish(result);
        // The tree shows each request's method and name; refresh it when a save changed them.
        let stale = match (
            self.state.tree.as_ref().and_then(|t| t.request(id)),
            self.state.saver.baseline(id),
        ) {
            (Some(shown), Some(saved)) => {
                shown.method != saved.template.method || shown.name != saved.template.name
            }
            _ => false,
        };
        if stale && self.state.saver.state(id) != SaveState::Failed {
            self.reload_tree();
        }
        if self.state.guard.is_some() {
            if self.state.saver.state(id) == SaveState::Dirty {
                self.pump_saves(Some(id));
            }
            self.check_guard_save(id);
        } else if self.state.autosave_due.is_none()
            && self.state.saver.has_pending()
            && self.state.saver.failures().next().is_none()
        {
            self.pump_saves(None);
        }
    }

    /// The short save state next to the Save button, a longer explanation for its hover text,
    /// whether saving is possible now, and its tone.
    pub fn save_label(&self) -> Option<SaveStatus<'static>> {
        let pane = self.state.editor.as_ref()?;
        let (word, detail, enabled) = if !pane.invalid.is_empty() {
            (
                SaveWord::Invalid,
                "Fix the highlighted fields to save",
                false,
            )
        } else if let Some(id) = pane.editor.id() {
            match self.state.saver.state(id) {
                SaveState::Saving => (SaveWord::Saving, "Saving the request", false),
                SaveState::Failed => (
                    SaveWord::Failed,
                    "The request changes could not be saved; retry or discard them",
                    true,
                ),
                SaveState::Dirty => (SaveWord::Unsaved, "Unsaved request changes", true),
                SaveState::Saved if self.state.settings.autosave => {
                    (SaveWord::Saved, "Changes are saved automatically", false)
                }
                SaveState::Saved => (SaveWord::Saved, "The request is saved", false),
            }
        } else {
            (SaveWord::Draft, "Not saved to a collection yet", true)
        };
        Some(SaveStatus {
            word,
            detail,
            enabled,
        })
    }

    pub fn save_button_text(&self) -> &'static str {
        match self.state.editor.as_ref().map(|p| {
            (
                p.editor.id(),
                p.editor.id().map(|id| self.state.saver.state(id)),
            )
        }) {
            Some((None, _)) => "Save to collection…",
            Some((_, Some(SaveState::Failed))) => "Retry save",
            _ => "Save request",
        }
    }

    // ---- editing ----------------------------------------------------------------------------

    /// Replace what the open request sends with a pasted curl command, keeping its identity,
    /// name, description and place: an ordinary unsaved edit (the URL field it is pasted into
    /// exists only while a request is open).
    fn paste_curl(&mut self, command: &str, now: f64) {
        let Ok(parsed) = imposter_app::core::curl::parse(command) else {
            return;
        };
        let Some(pane) = &mut self.state.editor else {
            return;
        };
        let mut request = pane.editor.identity().clone();
        let kept = &request.template;
        request.template = imposter_app::core::model::RequestTemplate {
            name: kept.name.clone(),
            description: pane.editor.description.clone(),
            position: kept.position,
            checks: pane.editor.checks.clone(),
            captures: pane.editor.captures.clone(),
            ..parsed.template
        };
        pane.editor = Editor::load(&request);
        pane.custom_method = None;
        self.edited(false, false, now);
        self.load_snapshot();
        self.request_status("Replaced from curl — not saved yet", Tone::Muted);
        if !parsed.warnings.is_empty() {
            self.state.dialog = Some(Dialog::info(
                "Some curl options were not imported",
                parsed.warnings.join("\n"),
            ));
        }
    }

    fn edited(&mut self, url: bool, params: bool, now: f64) {
        let Some(pane) = &mut self.state.editor else {
            return;
        };
        if url {
            pane.editor.url_changed();
        }
        if params {
            pane.editor.params_changed();
        }
        match pane.editor.to_request() {
            Ok(request) => {
                pane.invalid.clear();
                if request.id.is_some() {
                    self.state.saver.update(&request);
                    if self.state.settings.autosave {
                        self.state.autosave_due = Some(now + AUTOSAVE_DELAY);
                    }
                }
            }
            Err(InvalidOptions(errors)) => pane.invalid = errors,
        }
    }

    fn autosave_tick(&mut self, ctx: &egui::Context, now: f64) {
        let held = ctx.input(|i| i.viewport().focused.unwrap_or(i.focused))
            && crate::shortcuts::text_field_focused(ctx);
        let was_held = std::mem::replace(&mut self.autosave_held, held);
        if held {
            return;
        }
        if was_held {
            for due in [
                &mut self.state.autosave_due,
                &mut self.state.variables.autosave_due,
                &mut self.state.mocks.autosave_due,
            ]
            .into_iter()
            .flatten()
            {
                *due = now + AUTOSAVE_DELAY;
            }
        }
        if !self.state.saver.is_writing()
            && Self::autosave_ready(ctx, now, &mut self.state.autosave_due)
        {
            self.pump_saves(None);
        }
        // A confirmation may discard the draft. An in-flight write wakes the UI on reply,
        // so a newer edit can keep its deadline without polling the store.
        if self.state.close != CloseState::Open || self.state.dialog.is_some() {
            return;
        }
        let variables = &mut self.state.variables;
        if !self.state.variables_changed_on_disk
            && !variables.is_saving()
            && Self::autosave_ready(ctx, now, &mut variables.autosave_due)
            && variables.dirty()
        {
            self.save_variables();
        }
        let mocks = &mut self.state.mocks;
        if !mocks.saving && Self::autosave_ready(ctx, now, &mut mocks.autosave_due) && mocks.dirty()
        {
            self.save_mocks(true);
        }
    }

    fn autosave_ready(ctx: &egui::Context, now: f64, deadline: &mut Option<f64>) -> bool {
        let Some(due) = *deadline else {
            return false;
        };
        if now >= due {
            *deadline = None;
            true
        } else {
            ctx.request_repaint_after(Duration::from_secs_f64(due - now));
            false
        }
    }

    fn file_picked(&mut self, target: FileRequest, path: &std::path::Path) {
        let path = path.display().to_string();
        if let FileRequest::Setting(field) = target {
            let screen = &mut self.state.settings_screen;
            if let Some(value) = field.value(&mut screen.form) {
                *value = path;
                screen.refresh_status();
            }
            return;
        }
        // A file inside the collections folder is kept relative to it, so the request finds
        // it in any checkout of the folder.
        let path = relative_to(&self.state.collections_folder, std::path::Path::new(&path))
            .unwrap_or(path);
        let Some(pane) = &mut self.state.editor else {
            return;
        };
        match target {
            FileRequest::Binary => pane.editor.binary_path = path,
            FileRequest::MultipartNew => pane.editor.multipart.push(FormItem::file("file", path)),
            FileRequest::Setting(_) => return,
        }
        self.state.actions.push(Action::Edited {
            url: false,
            params: false,
        });
    }

    // ---- sending ------------------------------------------------------------------------------

    pub fn is_executing(&self) -> bool {
        self.state.execution.is_some()
    }

    fn send(&mut self) {
        if let Some(execution) = &self.state.execution {
            self.bridge.cancel(execution.task);
            return;
        }
        let confirmation_open = self.production_dialog_is_open();
        self.state
            .pending_send
            .take_if(|attempt| attempt.confirmation.is_some() && !confirmation_open);
        if self.state.close != CloseState::Open || self.state.pending_send.is_some() {
            return;
        }
        let Some(pane) = &self.state.editor else {
            return;
        };
        let request = match pane.editor.to_request() {
            Ok(request) => request,
            Err(InvalidOptions(errors)) => {
                if let Some(pane) = &mut self.state.editor {
                    pane.invalid = errors;
                    pane.tab = EditorTab::Settings;
                }
                self.state.response.notice = Some((
                    "Fix the highlighted request settings before sending".into(),
                    Tone::Error,
                ));
                return;
            }
        };
        self.prepare_send(SendAttempt {
            request,
            generation: self.state.generation,
            screen: self.state.screen,
            environment: self.state.active_environment,
            folder: self.state.collections_folder.clone(),
            confirmation: None,
        });
    }

    fn prepare_send(&mut self, mut attempt: SendAttempt) {
        let approved = attempt.confirmation.take();
        let request = attempt.request.clone();
        let folder = attempt.folder.clone();
        self.state.pending_send = Some(attempt);
        let db = self.db.clone();
        self.bridge.spawn(move |_| async move {
            Message::SendPrepared(
                executor::prepare_desktop_send(&db, request, folder, approved).await,
            )
        });
    }

    fn send_prepared(&mut self, result: Result<executor::DesktopSend, StoreError>) {
        use executor::DesktopSend;
        let Some(mut attempt) = self.state.pending_send.take() else {
            return;
        };
        if self.state.close != CloseState::Open || self.state.dialog.is_some() {
            return;
        }
        if !attempt.is_current(&self.state) {
            self.send_target_changed();
            return;
        }
        match result {
            Ok(DesktopSend::Ready(prepared)) => self.start_send(attempt.generation, prepared),
            Ok(DesktopSend::Confirm(target)) => {
                self.state.dialog = Some(Dialog::send_production(
                    &attempt.request.template.name,
                    &target.name,
                ));
                attempt.confirmation = Some(target);
                self.state.pending_send = Some(attempt);
            }
            Ok(DesktopSend::TargetChanged) => self.send_target_changed(),
            Err(error) => self.executed(attempt.generation, Err(ExecuteError::from(error).into())),
        }
    }

    fn confirm_production_send(&mut self) {
        if let Some(attempt) = self.state.pending_send.take() {
            if attempt.confirmation.is_some() && attempt.is_current(&self.state) {
                self.prepare_send(attempt);
            } else {
                self.send_target_changed();
            }
        }
    }

    fn send_target_changed(&mut self) {
        self.request_status(
            "Send cancelled. The request or environment changed. Send again when ready.",
            Tone::Warning,
        );
    }

    fn dismiss_production_send(&mut self) {
        if self.production_dialog_is_open() {
            self.state.pending_send = None;
            self.state.dialog = None;
        }
    }

    fn production_dialog_is_open(&self) -> bool {
        matches!(
            self.state.dialog,
            Some(Dialog::Confirm {
                purpose: ConfirmPurpose::SendProduction,
                ..
            })
        )
    }

    fn start_send(&mut self, generation: u64, prepared: Box<executor::PreparedSend>) {
        let db = self.db.clone();
        let notify = self.bridge.notifier();
        let sink: imposter_app::http::EventSink = Arc::new(move |events| {
            notify(Message::StreamEvents { generation, events });
        });
        self.state.response.live_events.clear();
        let task = self.bridge.spawn(move |cancel| async move {
            let result =
                executor::execute_prepared_streaming(&db, prepared, cancel, Some(sink)).await;
            Message::Executed {
                generation,
                result: result.map(Box::new).map_err(NotSent::from),
            }
        });
        self.state.execution = Some(Execution {
            task,
            shown_at: None,
        });
        self.state.response.blocked = None;
        self.state.response.pending = true;
        // The status line says "Sending…" with the elapsed time while it runs; the shown
        // response keeps its notice so the body does not move, but an error is answered.
        self.state
            .response
            .notice
            .take_if(|(_, tone)| *tone == Tone::Error);
    }

    fn executed(&mut self, generation: u64, mut result: Result<Box<Executed>, NotSent>) {
        self.state.execution = None;
        self.state.response.pending = false;
        // Captured values are written even when the user has moved on: a login's token must
        // not depend on staying on the login request.
        let kept = match &mut result {
            Ok(executed) => self.write_captures(std::mem::take(&mut executed.writes)),
            Err(_) => None,
        };
        // A send may have got or refreshed the token the Auth tab shows.
        if let Some(pane) = &mut self.state.editor {
            pane.token.checked = None;
        }
        // A response that set cookies changed a jar the Variables screen may list.
        if result
            .as_ref()
            .is_ok_and(|executed| !executed.response.set_cookies.is_empty())
        {
            self.load_cookies(self.state.variables.scope);
        }
        if self.smoke.as_ref().is_some_and(|s| s.sent) {
            let outcome = match &result {
                Ok(executed) if executed.response.outcome == ExchangeOutcome::Response => {
                    Ok(executed.response.status)
                }
                Ok(executed) => Err(format!(
                    "{:?} {}: {}",
                    executed.response.outcome,
                    executed.response.error_kind,
                    executed.response.reason
                )),
                Err(error) => Err(error.message.clone()),
            };
            return self.finish_smoke(outcome);
        }
        if self.state.history.loaded {
            self.load_history();
        }
        if generation != self.state.generation {
            if let Some(kept) = kept {
                self.status_for(&kept.detail(), Tone::Warning, 2.0 * STATUS_SECONDS);
            }
            return;
        }
        match result {
            Ok(executed) => {
                let response = executed.response;
                let (summary, tone) = if response.history_error.is_empty() {
                    crate::viewer::outcome_summary(&response)
                } else {
                    (response.history_error.clone(), Tone::Warning)
                };
                self.request_status(&summary, tone);
                self.state.response.shown_run = executed.record;
                let limit = self.state.appearance.preview_limit;
                self.state.response.show(response, limit);
                self.state.response.sent = Some(
                    crate::viewer::sent_request_of(&executed.sent, executed.attach_cookies, limit)
                        .as_text(),
                );
                self.state.response.captures_not_set = kept;
                if let Some(id) = self.state.editor.as_ref().and_then(|p| p.editor.id()) {
                    self.load_runs(id);
                }
            }
            Err(not_sent) => {
                // The response pane says why and what to do; the status bar only that
                // nothing went out.
                self.request_status("Not sent", Tone::Error);
                self.state.response.notice = None;
                self.state.response.blocked = Some(not_sent);
            }
        }
    }

    fn show_run(&mut self, id: ExecutionId) {
        self.state.response.shown_run = Some(id);
        let generation = self.state.generation;
        self.task(
            move |db| executions::execution(db, id),
            move |result| Message::Run {
                generation,
                result: result.map(|record| record.map(Box::new)).map_err(failure),
            },
        );
    }

    // ---- tree and collection operations ---------------------------------------------------------

    fn named(&mut self, purpose: NamePurpose, name: String) {
        let reload = |result: Result<(), StoreError>| Message::Changed {
            reload_collections: false,
            result: result.map_err(failure),
        };
        match purpose {
            NamePurpose::NewCollection => self.navigate(Navigation::CreateCollection(name)),
            NamePurpose::NewRequest { folder } => {
                self.navigate(Navigation::CreateRequest { folder, name });
            }
            NamePurpose::NewFolder { parent } => {
                let Some(collection) = self.state.collection else {
                    return;
                };
                let db = self.db.clone();
                self.bridge.spawn(move |_| async move {
                    let result = ops::create_folder(&db, collection, parent, name)
                        .await
                        .map(drop);
                    reload(result)
                });
            }
            NamePurpose::RenameCollection(id) => self.task(
                move |db| collections::rename_collection(db, id, &name),
                |result| Message::Changed {
                    reload_collections: true,
                    result: result.map_err(failure),
                },
            ),
            NamePurpose::Rename(NodeId::Folder(id)) => {
                self.task(move |db| collections::rename_folder(db, id, &name), reload);
            }
            NamePurpose::Rename(NodeId::Request(id)) => {
                let new_name = name.clone();
                if let Some(pane) = &mut self.state.editor
                    && pane.editor.id() == Some(id)
                {
                    let folder = pane.editor.identity().folder_id;
                    pane.editor.adopt_metadata(&new_name, folder);
                }
                self.state
                    .saver
                    .adopt_metadata(id, |request| request.template.name.clone_from(&new_name));
                self.task(move |db| collections::rename_request(db, id, &name), reload);
            }
            NamePurpose::SaveDraft(collection) => self.save_draft(collection, name),
        }
    }

    /// Create or rename an environment and set its color, in one command.
    fn environment_named(
        &mut self,
        id: Option<EnvironmentId>,
        name: String,
        color: Option<EnvColor>,
        production: Option<bool>,
        share: bool,
    ) {
        let db = self.db.clone();
        self.bridge.spawn(move |_| async move {
            let result = db
                .call(move |tx| {
                    let id = match id {
                        Some(id) => {
                            environments::rename_environment(tx, id, &name)?;
                            id
                        }
                        None => environments::create_environment(tx, &name, &Variables::new())?.id,
                    };
                    environments::set_environment_color(tx, id, color)?;
                    // An edit to name or color preserves the flag in the current store snapshot.
                    if let Some(production) = production {
                        environments::set_environment_production(tx, id, production)?;
                    }
                    if environments::environment(tx, id)?.is_some_and(|e| e.share_values != share) {
                        environments::set_share_values(tx, id, share)?;
                    }
                    Ok((
                        id,
                        environments::environments(tx)?,
                        environments::active_environment(tx)?,
                    ))
                })
                .await;
            match result {
                Ok((id, list, active)) => Message::Environments {
                    select: Some(Scope::Environment(id)),
                    result: Ok((list, active)),
                },
                Err(error) => Message::Environments {
                    select: None,
                    result: Err(failure(error)),
                },
            }
        });
    }

    fn confirmed(&mut self, purpose: ConfirmPurpose, now: f64) {
        match purpose {
            ConfirmPurpose::DeleteCollection(id) => {
                if self.state.editor.as_ref().is_some_and(|p| {
                    p.editor.identity().collection_id == Some(id) && p.editor.id().is_some()
                }) {
                    self.clear_editor();
                }
                self.state.collection = None;
                self.state.tree = None;
                self.task(
                    move |db| collections::delete_collection(db, id),
                    |result| Message::Changed {
                        reload_collections: true,
                        result: result.map_err(failure),
                    },
                );
            }
            ConfirmPurpose::Delete(node) => {
                let open = self.state.editor.as_ref().and_then(|p| p.editor.id());
                let affected = match node {
                    NodeId::Request(id) => open == Some(id),
                    NodeId::Folder(folder) => open.is_some_and(|open| {
                        self.state
                            .tree
                            .as_ref()
                            .is_some_and(|t| t.requests_under(folder).contains(&open))
                    }),
                };
                if affected {
                    self.clear_editor();
                }
                let reload = |result: Result<(), StoreError>| Message::Changed {
                    reload_collections: false,
                    result: result.map_err(failure),
                };
                match node {
                    NodeId::Folder(id) => {
                        self.task(move |db| collections::delete_folder(db, id), reload);
                    }
                    NodeId::Request(id) => {
                        self.task(move |db| collections::delete_request(db, id), reload);
                    }
                }
            }
            ConfirmPurpose::DeleteEnvironment(id) => {
                let select =
                    (self.state.variables.scope == Scope::Environment(id)).then_some(Scope::Global);
                self.task(
                    move |db| {
                        environments::delete_environment(db, id)?;
                        Ok((
                            environments::environments(db)?,
                            environments::active_environment(db)?,
                        ))
                    },
                    move |result| Message::Environments {
                        select,
                        result: result.map_err(failure),
                    },
                );
            }
            ConfirmPurpose::ClearHistory => self.task(
                |db| executions::clear(db),
                |result| match result {
                    Ok(()) => Message::HistoryPage {
                        generation: 0,
                        result: Ok(Vec::new()),
                    },
                    Err(error) => Message::HistoryPage {
                        generation: 0,
                        result: Err(failure(error)),
                    },
                },
            ),
            ConfirmPurpose::ClearVariables(scope) => {
                let screen = &mut self.state.variables;
                if screen.scope == scope {
                    screen.rows.clear();
                    screen.secrets.clear();
                    self.variables_edited(now);
                }
            }
            ConfirmPurpose::RemoveCookie(scope) => {
                let cookie = self.state.variables.removing_cookie.take();
                if let (Some(cookie), Ok(environment)) = (cookie, Self::jar_of(scope)) {
                    self.task(
                        move |db| imposter_app::cookies::remove(db, environment, &cookie),
                        move |result| Message::CookiesLoaded {
                            scope,
                            result: result.map_err(failure),
                        },
                    );
                }
            }
            ConfirmPurpose::ClearCookies(scope) => {
                if let Ok(environment) = Self::jar_of(scope) {
                    self.task(
                        move |db| {
                            imposter_app::cookies::clear(db, environment)?;
                            imposter_app::cookies::list(db, environment)
                        },
                        move |result| Message::CookiesLoaded {
                            scope,
                            result: result.map_err(failure),
                        },
                    );
                }
            }
            ConfirmPurpose::RevertVariables(scope) => {
                if self.state.variables.scope == scope {
                    self.revert_variables();
                }
            }
            ConfirmPurpose::DiscardOnClose => {
                self.state.saver.discard(None);
                self.state.close = CloseState::Ready;
            }
            ConfirmPurpose::PostmanExport => self.pick_postman_destination(),
            ConfirmPurpose::SendProduction => self.confirm_production_send(),
            // Through the actions, which carry the time the run starts at.
            ConfirmPurpose::StartLoad => {
                self.state
                    .actions
                    .push(Action::Load(crate::load_screen::LoadAction::Start {
                        confirmed: true,
                    }));
            }
            ConfirmPurpose::StartRun => {
                self.run_action(crate::run_screen::RunAction::Start { confirmed: true });
            }
        }
    }

    fn move_node(&mut self, node: NodeId, target: Option<FolderId>, index: usize) {
        if let (NodeId::Folder(id), Some(target)) = (node, target)
            && id == target
        {
            return;
        }
        let reload = |result: Result<(), StoreError>| Message::Changed {
            reload_collections: false,
            result: result.map_err(failure),
        };
        if let NodeId::Request(id) = node {
            if let Some(pane) = &mut self.state.editor
                && pane.editor.id() == Some(id)
            {
                let name = pane.editor.name().to_owned();
                pane.editor.adopt_metadata(&name, target);
            }
            self.state
                .saver
                .adopt_metadata(id, |request| request.folder_id = target);
        }
        self.task(
            move |db| collections::place(db, node, target, index),
            reload,
        );
    }

    // ---- actions ----------------------------------------------------------------------------------

    pub fn handle(&mut self, action: Action, now: f64) {
        if !matches!(
            action,
            Action::DeferVariableSelection(_)
                | Action::Variables(VariablesAction::EditValue { .. })
        ) {
            self.resolve_variable_selection(now);
        }
        match action {
            Action::SelectCollection(id) if Some(id) != self.state.collection => {
                self.navigate(Navigation::SelectCollection(id));
            }
            Action::SelectCollection(_) => {}
            Action::Select(node) => self.state.selected = Some(node),
            Action::OpenRequest(id)
                if self.state.editor.as_ref().and_then(|p| p.editor.id()) == Some(id) => {}
            Action::OpenRequest(id) => self.navigate(Navigation::Open(id)),
            Action::DuplicateRequest(id) => {
                let edited = if let Some(pane) = &mut self.state.editor
                    && pane.editor.id() == Some(id)
                {
                    match pane.editor.to_request() {
                        Ok(request) => Some(Box::new(request.template)),
                        Err(InvalidOptions(errors)) => {
                            pane.invalid = errors;
                            pane.tab = EditorTab::Settings;
                            return;
                        }
                    }
                } else {
                    None
                };
                self.navigate(Navigation::Duplicate { id, edited });
            }
            Action::Prompt(dialog) => {
                if let Dialog::Palette(palette) = &dialog {
                    if palette.mode == crate::palette::Mode::RunTarget {
                        self.task(collections::run_targets, |result| {
                            Message::RunTargets(result.map_err(failure))
                        });
                    } else {
                        self.load_request_index();
                    }
                }
                self.state.dialog = Some(dialog);
            }
            Action::OpenIn {
                collection,
                request,
            } => {
                self.navigate_screen(ScreenNavigation::OpenRequest(collection, request));
            }
            Action::PasteCurl(command) => self.paste_curl(&command, now),
            Action::FormatBody => {
                let formatted = self.state.editor.as_mut().is_some_and(|pane| {
                    let editor = &mut pane.editor;
                    if editor.body_type == BodyType::Json
                        && pane.body_editor.format(&mut editor.body_text)
                    {
                        pane.tab = EditorTab::Body;
                        true
                    } else {
                        false
                    }
                });
                if formatted {
                    self.edited(false, false, now);
                }
            }
            Action::AddCheck(check) => {
                if let Some(pane) = &mut self.state.editor {
                    pane.editor.checks.push(check);
                    pane.tab = EditorTab::Tests;
                    self.edited(false, false, now);
                }
            }
            Action::AddCapture(capture) => {
                if let Some(pane) = &mut self.state.editor {
                    pane.editor.captures.push(capture);
                    pane.tab = EditorTab::Captures;
                    self.edited(false, false, now);
                }
            }
            Action::ToggleSidebar => {
                self.state.layout.sidebar_visible = !self.state.layout.sidebar_visible;
            }
            Action::Disk(choice) => self.disk_choice(choice),
            Action::ChooseCollectionsFolder => self.pick(
                FileDialog::Folder {
                    title: "Choose the collections folder",
                },
                |paths| Message::FolderPicked(paths.into_iter().next()),
            ),
            Action::SetAppearance(appearance) => {
                self.state.appearance = appearance;
                let limit = appearance.preview_limit;
                self.state.response.set_limit(limit);
                self.state.history.response.set_limit(limit);
                self.state.run.pane.set_limit(limit);
                let stored = serde_json::to_value(appearance).unwrap_or(Value::Null);
                self.write_ui_state(APPEARANCE_KEY, stored);
            }
            Action::ToggleLayout => {
                let orientation = self.state.layout.orientation.switched();
                self.state.layout.choose_orientation(orientation);
            }
            Action::ChooseLayout(orientation) => self.state.layout.choose_orientation(orientation),
            Action::Move {
                node,
                target,
                index,
            } => self.move_node(node, target, index),
            Action::Save => match self.state.screen {
                Screen::Variables => self.save_variables(),
                Screen::Settings => self.save_settings(),
                Screen::Mocks => self.save_mocks(false),
                Screen::Requests if self.state.guard.is_none() => self.save_current(),
                Screen::Requests | Screen::History | Screen::Load | Screen::Run => {}
            },
            Action::Mock(action) => self.mock_action(action, now),
            Action::Load(action) => self.load_action(action, now),
            Action::LoadRequest(id) => {
                if let Some(target) = crate::load_screen::Target::from_tree(&self.state, id) {
                    self.handle(Action::LoadTarget(target), now);
                }
            }
            Action::LoadTarget(target) => self.navigate_screen(ScreenNavigation::Load(target)),
            Action::Run(action) => self.run_action(action),
            Action::RunFolder(folder) => {
                if let Some(target) = crate::run_screen::RunTarget::from_tree(&self.state, folder) {
                    self.handle(Action::RunTarget(target), now);
                }
            }
            Action::RunTarget(target) => self.navigate_screen(ScreenNavigation::Run(target)),
            Action::SettingsEdited => self.state.settings_screen.refresh_status(),
            Action::CheckPath(path) => {
                self.state.settings_screen.paths.insert(path.clone(), None);
                self.bridge.spawn(move |_| async move {
                    let exists = transfer::is_file(PathBuf::from(&path)).await;
                    Message::PathChecked { path, exists }
                });
            }
            Action::CopyCurl => self.copy_curl(),
            Action::Token(action) => self.token(action),
            Action::Send => self.send(),
            Action::PickFile(target) => self.pick(
                FileDialog::Open {
                    title: "Choose upload file",
                    filter: None,
                },
                move |paths| Message::FilePicked {
                    target,
                    path: paths.into_iter().next(),
                },
            ),
            Action::Import => self.pick(
                FileDialog::Open {
                    title: "Import collection",
                    filter: Some(("Collections and OpenAPI", &["json", "yaml", "yml"])),
                },
                |paths| Message::ImportPicked(paths.into_iter().next()),
            ),
            Action::Export => self.prompt_export(),
            Action::SaveBody { bytes, name, cut } => self.pick(
                FileDialog::Save {
                    title: "Save response body",
                    name,
                    filter: None,
                },
                move |paths| Message::BodySavePicked {
                    path: paths.into_iter().next(),
                    bytes,
                    cut,
                },
            ),
            Action::ShowRun(id) => self.show_run(id),
            Action::ResponseTool(kind, tool) => self.pane(kind).pending_tool = Some(tool),
            Action::Edited { url, params } => self.edited(url, params, now),
            Action::Screen(screen) => self.navigate_screen(ScreenNavigation::Show(screen)),
            Action::SetEnvironment(id) => self.set_environment(id),
            Action::ManageEnvironments => {
                let scope = self
                    .state
                    .active_environment
                    .map_or(Scope::Global, Scope::Environment);
                self.navigate_screen(ScreenNavigation::VariablesScope(scope));
            }
            Action::OpenVariablesScope(scope) => {
                self.navigate_screen(ScreenNavigation::VariablesScope(scope));
            }
            Action::OpenDefinition(scope, name) => {
                self.variables_navigate(VarTransition::OpenDefinition(scope, name));
            }
            Action::DefineVariable(scope, name) => {
                self.variables_navigate(VarTransition::Define(scope, name));
            }
            Action::ChooseValue { scope, name, value } => self.choose_value(scope, name, value),
            Action::DeferVariableSelection(click) => {
                if self
                    .state
                    .variables
                    .value_click
                    .as_ref()
                    .is_some_and(|previous| previous.chip != click.chip)
                {
                    self.resolve_variable_selection(now);
                }
                self.state.variables.value_click = Some(click);
            }
            Action::Variables(action) => self.variables_action(action, now),
            Action::History(action) => self.history_action(action),
        }
    }

    fn navigate_screen(&mut self, next: ScreenNavigation) {
        let screen = match &next {
            ScreenNavigation::Show(screen) => *screen,
            ScreenNavigation::OpenRequest(..) => Screen::Requests,
            ScreenNavigation::Load(_) => Screen::Load,
            ScreenNavigation::Run(_) => Screen::Run,
            ScreenNavigation::OpenResult => Screen::History,
            ScreenNavigation::VariablesScope(_) => Screen::Variables,
        };
        if self.state.settings.autosave && screen != self.state.screen {
            match self.state.screen {
                Screen::Variables => return self.variables_navigate(VarTransition::Screen(next)),
                Screen::Mocks => {
                    return self.mocks_transition(crate::mock_screen::Transition::Screen(next));
                }
                _ => {}
            }
        }
        self.perform_screen_navigation(next);
    }

    fn perform_screen_navigation(&mut self, next: ScreenNavigation) {
        match next {
            ScreenNavigation::Show(screen) => self.show_screen(screen),
            ScreenNavigation::OpenRequest(collection, request) => {
                self.show_screen(Screen::Requests);
                if self.state.editor.as_ref().and_then(|p| p.editor.id()) != Some(request) {
                    self.navigate(Navigation::OpenIn {
                        collection,
                        request,
                    });
                }
            }
            ScreenNavigation::Load(target) => {
                if self.state.load.run.is_none() {
                    self.state.load.target = Some(target);
                    self.state.load.error = None;
                }
                self.show_screen(Screen::Load);
            }
            ScreenNavigation::Run(target) => {
                if self.state.run.run.is_none() {
                    self.state.run.target = Some(target);
                }
                self.show_screen(Screen::Run);
            }
            ScreenNavigation::OpenResult => {
                self.show_screen(Screen::History);
                self.pick(
                    FileDialog::Open {
                        title: "Open result file",
                        filter: Some(("Imposter results", &["json"])),
                    },
                    |paths| Message::ResultPicked(paths.into_iter().next()),
                );
            }
            ScreenNavigation::VariablesScope(scope) => {
                if self.state.variables.scope == scope && self.state.variables.loaded {
                    // Opening the same scope keeps its unsaved edits.
                    self.show_screen(Screen::Variables);
                } else {
                    self.variables_navigate(VarTransition::Open(scope));
                }
            }
        }
    }

    fn show_screen(&mut self, screen: Screen) {
        self.state.screen = screen;
        if screen == Screen::Mocks && !self.state.mocks.loaded() {
            self.load_mocks();
        }
        if screen == Screen::History && !self.state.history.loaded {
            self.load_history();
        }
        if screen == Screen::Variables && !self.state.variables.loaded {
            self.load_variables(self.state.variables.scope);
        }
        if screen == Screen::Settings {
            // Files may have come or gone since the paths were last checked.
            self.state.settings_screen.paths.clear();
            if !self.state.settings_screen.is_loaded() {
                self.load_settings();
            }
        }
    }

    fn dialog_outcome(&mut self, outcome: Outcome, now: f64) {
        match outcome {
            Outcome::Open => {}
            Outcome::Closed => {
                self.dismiss_production_send();
                self.state.dialog = None;
                if self
                    .state
                    .guard
                    .as_ref()
                    .is_some_and(|g| g.stage == GuardStage::NamingDraft)
                {
                    self.cancel_guard();
                }
            }
            Outcome::Name(purpose, name) => {
                self.state.dialog = None;
                self.named(purpose, name);
            }
            Outcome::Environment {
                id,
                name,
                color,
                production,
                share,
            } => {
                self.state.dialog = None;
                self.environment_named(id, name, color, production, share);
            }
            Outcome::Confirmed(purpose) => {
                self.state.dialog = None;
                self.confirmed(purpose, now);
            }
            Outcome::Guard(choice) => {
                self.state.dialog = None;
                self.guard_choice(choice);
            }
            Outcome::VariablesGuard(choice) => {
                self.state.dialog = None;
                self.variables_choice(choice);
            }
            Outcome::ApplyVariableValue => {
                if let Some(Dialog::VariableValue {
                    scope,
                    row,
                    original,
                    value,
                    ..
                }) = self.state.dialog.take()
                    && self.state.variables.scope == scope
                    && let Some(row) = self.state.variables.value_row(row)
                    && row.replace_value(&original, value)
                {
                    self.variables_edited(now);
                }
            }
            Outcome::MocksGuard(choice) => {
                self.state.dialog = None;
                self.mocks_choice(choice);
            }
            Outcome::SettingsGuard(choice) => {
                self.state.dialog = None;
                self.settings_choice(choice);
            }
            Outcome::Move(node, target) => {
                self.state.dialog = None;
                self.move_node(node, target, usize::MAX);
            }
            Outcome::Companions(include) => {
                let Some(Dialog::Companions { path }) = self.state.dialog.take() else {
                    return;
                };
                if include {
                    self.pick(
                        FileDialog::OpenMany {
                            title: "Select companion files",
                        },
                        move |companions| Message::CompanionsPicked { path, companions },
                    );
                } else {
                    self.read_import(path, Vec::new());
                }
            }
            Outcome::Import => {
                if let Some(Dialog::Import {
                    preview,
                    remove_unsupported,
                    ..
                }) = self.state.dialog.take()
                {
                    self.navigate(Navigation::Import {
                        preview,
                        remove_unsupported,
                    });
                }
            }
            Outcome::Palette => {
                if let Some(Dialog::Palette(palette)) = self.state.dialog.take()
                    && let Some(action) = palette.chosen
                {
                    self.state.actions.push(action);
                }
            }
            Outcome::Scripts => {
                if let Some(Dialog::Scripts {
                    target, scripts, ..
                }) = self.state.dialog.take()
                {
                    self.save_scripts(target, scripts);
                }
            }
            Outcome::Curl => {
                if let Some(Dialog::Curl { text }) = self.state.dialog.take()
                    && let Ok(parsed) = imposter_app::core::curl::parse(&text)
                {
                    let request = Request {
                        template: parsed.template,
                        ..Request::default()
                    };
                    self.navigate(Navigation::Restore {
                        request: Box::new(request),
                        status: "Opened the curl command as a draft",
                        response: None,
                    });
                }
            }
            Outcome::Export => {
                if let Some(Dialog::Export {
                    environments,
                    globals,
                    postman,
                }) = self.state.dialog.take()
                {
                    let chosen = environments
                        .into_iter()
                        .filter(|(_, _, include)| *include)
                        .map(|(id, _, _)| id)
                        .collect();
                    self.export(chosen, globals, postman);
                }
            }
        }
    }

    // ---- import and export ----------------------------------------------------------------------

    /// Check, get or clear the open request's OAuth 2.0 token, for the Auth tab.
    fn token(&mut self, action: TokenAction) {
        let generation = self.state.generation;
        let environment = self.state.active_environment;
        let Some(pane) = &mut self.state.editor else {
            return;
        };
        if action == TokenAction::Cancel {
            if let Some(task) = pane.token.signing_in {
                self.bridge.cancel(task);
            }
            return;
        }
        let Ok(request) = pane.editor.to_request() else {
            pane.token.state = Some(Err("Fix the highlighted request settings first.".into()));
            return;
        };
        pane.token.busy = true;
        pane.token.checked = Some((pane.editor.auth.oauth.clone(), environment));
        if action == TokenAction::Get {
            pane.token.state = None;
        }
        let signs_in = pane.editor.auth.oauth.grant
            == imposter_app::core::model::OAuthGrant::AuthorizationCode;
        let db = self.db.clone();
        let browser = self.browser();
        let task = self.bridge.spawn(move |cancel| async move {
            let now = executor::now().0;
            let result = match action {
                // Cancel stops a sign-in before getting here.
                TokenAction::Check | TokenAction::Cancel => {
                    imposter_app::oauth::state(&db, &request, now).await
                }
                TokenAction::Get => {
                    imposter_app::oauth::fetch(&db, &request, &cancel, browser, now).await
                }
                TokenAction::Clear => match imposter_app::oauth::clear(&db, &request).await {
                    Ok(()) => imposter_app::oauth::state(&db, &request, now).await,
                    Err(error) => Err(error),
                },
            };
            Message::Token {
                generation,
                result: result.map_err(failure),
                got: action == TokenAction::Get,
            }
        });
        if let Some(pane) = &mut self.state.editor
            && action == TokenAction::Get
            && signs_in
        {
            pane.token.signing_in = Some(task);
        }
    }

    /// The open request as curl, resolved the way Send would resolve it now.
    fn copy_curl(&mut self) {
        let Some(pane) = &self.state.editor else {
            return;
        };
        let Ok(request) = pane.editor.to_request() else {
            return self.error(
                "Copy as curl failed",
                "Fix the highlighted request settings first.",
            );
        };
        let db = self.db.clone();
        self.bridge.spawn(move |_| async move {
            let result = executor::curl_with_identity_notice(&db, &request).await;
            Message::Curl(result.map_err(failure))
        });
    }

    fn load_request_index(&mut self) {
        self.task(collections::request_index, |result| {
            Message::RequestIndex(result.map_err(failure))
        });
    }

    fn read_import(&mut self, path: PathBuf, companions: Vec<PathBuf>) {
        let db = self.db.clone();
        self.bridge.spawn(move |_| async move {
            let result = transfer::read_preview(&db, path, companions).await;
            Message::ImportPreviewed(result.map(Box::new).map_err(failure))
        });
    }

    /// Show the imported collection and reload the variables it may have added.
    fn imported(&mut self, id: CollectionId) {
        self.reload_collections(Some(id));
        let screen = &self.state.variables;
        let select = (screen.loaded && !screen.dirty()).then_some(screen.scope);
        self.task(
            |db| {
                Ok((
                    environments::environments(db)?,
                    environments::active_environment(db)?,
                ))
            },
            move |result| Message::Environments {
                select,
                result: result.map_err(failure),
            },
        );
        self.status("Collection imported");
    }

    fn prompt_export(&mut self) {
        if self.state.collection.is_none() {
            self.state.dialog = Some(Dialog::info(
                "Export collection",
                "Select a collection first",
            ));
            return;
        }
        self.state.dialog = Some(Dialog::Export {
            environments: self
                .state
                .environments
                .iter()
                .map(|e| (e.id, e.name.clone(), false))
                .collect(),
            globals: false,
            postman: false,
        });
    }

    /// Export the selected collection as the editor shows it: unsaved edits of the open
    /// request are included, and pending autosaves are written too.
    fn export(&mut self, environments: Vec<EnvironmentId>, globals: bool, postman: bool) {
        let Some(collection) = self.state.collection else {
            return;
        };
        let draft = self
            .state
            .editor
            .as_ref()
            .and_then(|pane| pane.editor.to_request().ok());
        if self.state.settings.autosave {
            self.state.autosave_due = None;
            self.pump_saves(None);
        }
        let scope = ExportScope {
            collection: Some(collection),
            environments,
            globals,
            draft,
        };
        if postman {
            let db = self.db.clone();
            self.bridge.spawn(move |_| async move {
                let result =
                    transfer::postman_export(&db, scope)
                        .await
                        .map(|(document, data, warnings)| {
                            Box::new(PostmanExport {
                                document,
                                data,
                                warnings,
                            })
                        });
                Message::PostmanReady(result.map_err(failure))
            });
        } else {
            let scope = Box::new(scope);
            self.pick(native_export_dialog(), move |paths| {
                Message::NativeExportPicked {
                    scope,
                    path: paths.into_iter().next(),
                }
            });
        }
    }

    /// A bundle with environments or globals goes to a new directory, a lone collection to a
    /// file.
    fn pick_postman_destination(&mut self) {
        let Some(export) = &self.state.postman else {
            return;
        };
        let bundle =
            !export.document.environments.is_empty() || !export.document.globals.is_empty();
        let dialog = if bundle {
            FileDialog::Save {
                title: "New destination directory",
                name: "collection-export",
                filter: None,
            }
        } else {
            FileDialog::Save {
                title: "Export Postman collection",
                name: "collection.postman_collection.json",
                filter: Some(("Postman", "json")),
            }
        };
        self.pick(dialog, |paths| {
            Message::PostmanExportPicked(paths.into_iter().next())
        });
    }

    // ---- variables ------------------------------------------------------------------------------

    /// Reload what the open request's variables resolve to (after a load, an environment switch
    /// or saved variables). Uses the executor's own snapshot code.
    fn load_snapshot(&mut self) {
        let Some(request) = self.state.editor.as_ref().map(|p| {
            p.editor
                .to_request()
                .unwrap_or_else(|_| p.editor.identity().clone())
        }) else {
            self.state.snapshot = None;
            return;
        };
        self.state.snapshot_generation += 1;
        let generation = self.state.snapshot_generation;
        let db = self.db.clone();
        self.bridge.spawn(move |_| async move {
            let result = executor::inputs(&db, &request)
                .await
                .map(|inputs| Box::new(inputs.snapshot))
                .map_err(failure);
            Message::Snapshot { generation, result }
        });
    }

    fn set_environment(&mut self, id: Option<EnvironmentId>) {
        if id == self.state.active_environment {
            return;
        }
        self.state.active_environment = id;
        self.task(
            move |db| {
                environments::set_active_environment(db, id)?;
                Ok((
                    environments::environments(db)?,
                    environments::active_environment(db)?,
                ))
            },
            |result| Message::Environments {
                select: None,
                result: result.map_err(failure),
            },
        );
        let name = id
            .and_then(|id| self.state.environments.iter().find(|e| e.id == id))
            .map_or("Global (no environment)".to_owned(), |e| e.name.clone());
        self.status(&format!("Environment: {name}"));
    }

    fn load_variables(&mut self, scope: Scope) {
        self.state.variables_changed_on_disk = false;
        self.state.variables.autosave_due = None;
        self.state.variables.value_click = None;
        self.state.variables.scope = scope;
        self.state.variables.loaded = false;
        self.task(
            move |db| {
                let variables = scopes::editable(db, scope)?;
                let secrets = match SecretScope::of_scope(scope) {
                    Some(scope) => secrets::read(db, scope)?,
                    None => Variables::new(),
                };
                Ok((variables, secrets))
            },
            move |result| Message::VariablesLoaded {
                scope,
                result: result.map_err(failure),
            },
        );
        self.state.variables.cookies.clear();
        self.load_cookies(scope);
    }

    /// The jar whose cookies the Variables screen lists for `scope`, by its environment:
    /// Global's are those of requests sent without one; a collection has no jar (`Err`).
    fn jar_of(scope: Scope) -> Result<Option<EnvironmentId>, ()> {
        match SecretScope::of_scope(scope) {
            Some(SecretScope::Global) => Ok(None),
            Some(SecretScope::Environment(id)) => Ok(Some(id)),
            None => Err(()),
        }
    }

    fn load_cookies(&self, scope: Scope) {
        let Ok(environment) = Self::jar_of(scope) else {
            return;
        };
        self.task(
            move |db| imposter_app::cookies::list(db, environment),
            move |result| Message::CookiesLoaded {
                scope,
                result: result.map_err(failure),
            },
        );
    }

    /// The requests whose cookies `scope`'s jar keeps, in words for dialogs.
    fn jar_phrase(&self, scope: Scope) -> String {
        match scope {
            Scope::Environment(id) => {
                format!("requests sent with {}", self.environment_name(id))
            }
            _ => "requests sent without an environment".to_owned(),
        }
    }

    fn variables_loaded(
        &mut self,
        scope: Scope,
        result: Result<(scopes::EditableScope, Variables), Failure>,
    ) {
        let screen = &mut self.state.variables;
        if scope != screen.scope {
            return;
        }
        match result {
            Ok((variables, secrets)) => {
                screen.rows = vars::variable_rows(variables);
                screen.baseline = screen.rows.clone();
                screen.secrets = secrets
                    .into_iter()
                    .map(|(name, value)| vars::Row::new(name, value))
                    .collect();
                screen.secret_baseline = vars::secret_entries(&screen.secrets);
                screen.loaded = true;
                screen.status = None;
                if let Some(name) = screen.define.take() {
                    // "Define {{secret:x}}" adds a secret; any other name, a variable.
                    match imposter_app::core::variables::secret_name(&name) {
                        Some(secret) if SecretScope::of_scope(scope).is_some() => {
                            if !screen.secrets.iter().any(|row| row.name == secret) {
                                screen.secrets.push(vars::Row::new(secret, ""));
                            }
                        }
                        _ if !screen.rows.iter().any(|row| row.name == name) => {
                            screen.rows.push(vars::VariableRow::new(name.clone()));
                        }
                        _ => {}
                    }
                    screen.highlight = Some(name);
                    if screen.dirty() {
                        self.state
                            .actions
                            .push(Action::Variables(VariablesAction::Edited));
                    }
                }
            }
            Err(error) => {
                screen.status = Some(SaveWord::Unavailable);
                self.request_status(
                    &format!("Variables could not be loaded: {error}"),
                    Tone::Error,
                );
            }
        }
    }

    fn variables_navigate(&mut self, transition: VarTransition) {
        let screen = &mut self.state.variables;
        let automatic = self.state.settings.autosave;
        let needs_save = screen.dirty() || (automatic && screen.is_saving());
        if !needs_save {
            self.variables_perform(transition);
        } else if automatic && (screen.is_saving() || !self.state.variables_changed_on_disk) {
            screen.pending = Some(SaveTransition::Automatic(transition));
            self.save_variables();
        } else {
            self.variables_ask(transition);
        }
    }

    fn variables_ask(&mut self, transition: VarTransition) {
        self.state.variables.pending = Some(SaveTransition::Manual(transition));
        self.state.dialog = Some(Dialog::VariablesGuard);
    }

    fn variables_perform(&mut self, transition: VarTransition) {
        match transition {
            VarTransition::Scope(scope) => self.load_variables(scope),
            VarTransition::NewEnvironment => {
                self.state.dialog = Some(Dialog::new_environment());
            }
            VarTransition::RenameEnvironment(id) => {
                let environment = self.state.environments.iter().find(|e| e.id == id);
                let color = environment.and_then(|e| e.color);
                let share = environment.is_none_or(|e| e.share_values);
                self.state.dialog = Some(Dialog::rename_environment(
                    id,
                    &self.environment_name(id),
                    color,
                    environment.is_some_and(|e| e.production),
                    share,
                ));
            }
            VarTransition::DeleteEnvironment(id) => {
                let current = self.environment_name(id);
                let variables = self
                    .state
                    .environments
                    .iter()
                    .find(|e| e.id == id)
                    .map_or(0, |e| e.variables.len());
                self.state.dialog = Some(Dialog::delete_environment(id, &current, variables));
            }
            VarTransition::Open(scope) => {
                self.state.screen = Screen::Variables;
                self.load_variables(scope);
            }
            VarTransition::OpenDefinition(scope, name) => {
                self.state.screen = Screen::Variables;
                self.state.variables.highlight = Some(name);
                self.load_variables(scope);
            }
            VarTransition::Define(scope, name) => {
                self.state.screen = Screen::Variables;
                self.state.variables.define = Some(name);
                self.load_variables(scope);
            }
            VarTransition::ShareGlobals(share) => self.task(
                move |db| {
                    environments::set_globals_shared(db, share)?;
                    Ok(share)
                },
                |result| Message::GlobalsShared(result.map_err(failure)),
            ),
            VarTransition::Screen(next) => self.perform_screen_navigation(next),
            VarTransition::Close => self.settings_close(),
        }
    }

    /// A variables scope in a sentence: "Global", "the Dev environment", "the API collection".
    fn scope_phrase(&self, scope: Scope) -> String {
        match scope {
            Scope::Global => "Global".to_owned(),
            Scope::Environment(id) => format!("the {} environment", self.environment_name(id)),
            Scope::Collection(id) => self
                .state
                .collections
                .iter()
                .find(|c| c.id == id)
                .map_or_else(
                    || "the collection".to_owned(),
                    |c| format!("the {} collection", c.name),
                ),
        }
    }

    fn environment_name(&self, id: EnvironmentId) -> String {
        self.state
            .environments
            .iter()
            .find(|e| e.id == id)
            .map_or_else(String::new, |e| e.name.clone())
    }

    fn variables_choice(&mut self, choice: GuardChoice) {
        let Some(SaveTransition::Manual(transition)) = self.state.variables.pending.take() else {
            return;
        };
        match choice {
            GuardChoice::Save => {
                self.state.variables.pending = Some(SaveTransition::Manual(transition));
                self.save_variables();
            }
            GuardChoice::Discard => {
                self.revert_variables();
                self.variables_perform(transition);
            }
            GuardChoice::Cancel => {
                if matches!(transition, VarTransition::Close) {
                    self.state.close = CloseState::Open;
                }
            }
        }
    }

    fn revert_variables(&mut self) {
        let screen = &mut self.state.variables;
        screen.autosave_due = None;
        screen.rows.clone_from(&screen.baseline);
        screen.secrets = screen
            .secret_baseline
            .iter()
            .map(|(name, value)| vars::Row::new(name.clone(), value.clone()))
            .collect();
        screen.status = None;
    }

    /// Swap a variable's current value from the inspector. The Variables screen shows the new
    /// value at once when it is on that scope; with unsaved edits there the inspector does not
    /// offer the swap, so a later Save cannot quietly undo it.
    fn choose_value(&mut self, scope: Scope, name: String, value: String) {
        let screen = &self.state.variables;
        if screen.dirty() && screen.scope == scope {
            return;
        }
        let chosen = name.clone();
        self.task(
            move |db| scopes::choose_value(db, scope, &chosen, &value),
            move |result| Message::ValueChosen {
                scope,
                name,
                result: result.map_err(failure),
            },
        );
    }

    /// Write captured values in the background. Values for the scope the Variables screen
    /// has unsaved edits to are not written, so its Save cannot quietly undo them, nor they
    /// the edits; the returned message says which.
    fn write_captures(
        &mut self,
        writes: Vec<imposter_app::core::capture::Write>,
    ) -> Option<CapturesNotSet> {
        let screen = &self.state.variables;
        let blocked = screen.dirty().then_some(screen.scope);
        let (kept, writes): (Vec<_>, Vec<_>) = writes
            .into_iter()
            .partition(|w| w.scope.is_some() && w.scope == blocked);
        if !writes.is_empty() {
            // The pages whose rows change, secrets included, so a clean one reloads.
            let mut scopes: Vec<Scope> = Vec::new();
            for scope in writes.iter().filter_map(|w| w.scope) {
                if !scopes.contains(&scope) {
                    scopes.push(scope);
                }
            }
            // Names only: `secret:token` says a secret was stored without its value.
            let names: Vec<String> = writes
                .iter()
                .map(imposter_app::core::capture::Write::key)
                .collect();
            let db = self.db.clone();
            self.bridge.spawn(move |_| async move {
                Message::CapturesWritten {
                    scopes,
                    names,
                    result: executor::write_captures(&db, writes).await.map_err(failure),
                }
            });
        }
        blocked
            .filter(|_| !kept.is_empty())
            .map(|scope| CapturesNotSet {
                scope,
                names: kept
                    .iter()
                    .map(imposter_app::core::capture::Write::key)
                    .collect(),
            })
    }

    fn captures_written(
        &mut self,
        scopes: &[Scope],
        names: &[String],
        result: Result<(), Failure>,
    ) {
        match result {
            // Values can be secrets, so the status names the variables alone.
            Ok(()) => {
                let set = format!("set {}", names.join(", "));
                let (generation, screen) = (self.state.generation, self.state.screen);
                // Beside the send's result when that still shows, so neither hides the other.
                match &mut self.state.status {
                    Some(line) if line.lasting == (Lasting::While { generation, screen }) => {
                        line.text = format!("{} · {set}", line.text);
                    }
                    _ => self.status(&format!("Set {}", names.join(", "))),
                }
                let screen = &self.state.variables;
                if screen.loaded && scopes.contains(&screen.scope) && !screen.dirty() {
                    self.load_variables(screen.scope);
                }
                self.load_snapshot();
            }
            Err(error) => self.error("Captured values were not saved", error),
        }
    }

    fn value_chosen(&mut self, scope: Scope, name: &str, result: Result<(), Failure>) {
        match result {
            // Values appear only in the inspector, so the status names the variable alone.
            Ok(()) => {
                self.status(&format!("{name}: saved value chosen"));
                let screen = &self.state.variables;
                if screen.loaded && screen.scope == scope && !screen.dirty() {
                    self.load_variables(scope);
                }
                self.load_snapshot();
            }
            Err(error) => self.error("Value not changed", error),
        }
    }

    fn save_variables(&mut self) {
        let screen = &mut self.state.variables;
        if !screen.loaded || screen.is_saving() {
            return;
        }
        screen.autosave_due = None;
        let mut rows = screen.rows.clone();
        let checked = vars::to_scope(&mut rows)
            .map_err(|e| e.to_string())
            .and_then(|scope| Ok((scope, vars::to_secrets(&screen.secrets)?)));
        let (variables, secret_values) = match checked {
            Ok(checked) => checked,
            Err(error) => {
                screen.status = Some(SaveWord::Invalid);
                self.request_status(&error, Tone::Error);
                self.variables_save_failed();
                return;
            }
        };
        let captures = vars::capture_slots(&screen.baseline);
        screen.rows = rows;
        screen.saving = Some(VariableSave {
            rows: screen
                .rows
                .iter()
                .filter(|row| !row.blank())
                .cloned()
                .collect(),
            secrets: vars::secret_entries(&screen.secrets),
        });
        let scope = screen.scope;
        self.task(
            move |db| {
                scopes::write_editor(db, scope, variables, &captures)?;
                match SecretScope::of_scope(scope) {
                    Some(scope) => secrets::write(db, scope, &secret_values),
                    None => Ok(()),
                }
            },
            move |result| Message::VariablesSaved {
                scope,
                result: result.map_err(failure),
            },
        );
    }

    fn variables_saved(&mut self, scope: Scope, result: Result<(), Failure>) {
        let screen = &mut self.state.variables;
        let Some(saved) = screen.saving.take() else {
            return;
        };
        match result {
            Ok(()) => {
                if scope == screen.scope {
                    screen.baseline = saved.rows;
                    screen.secret_baseline = saved.secrets;
                    screen.status = None;
                }
                match screen.pending.take() {
                    Some(SaveTransition::Automatic(next)) => self.variables_navigate(next),
                    Some(SaveTransition::Manual(next)) if self.state.settings.autosave => {
                        self.variables_navigate(next);
                    }
                    Some(SaveTransition::Manual(next)) => self.variables_perform(next),
                    None => {}
                }
                self.load_snapshot();
            }
            Err(error) => {
                screen.status = Some(SaveWord::Failed);
                self.request_status(
                    &format!("Variables not saved, changes kept: {error}"),
                    Tone::Error,
                );
                self.variables_save_failed();
            }
        }
    }

    fn variables_save_failed(&mut self) {
        match self.state.variables.pending.take() {
            Some(SaveTransition::Automatic(next)) => self.variables_ask(next),
            Some(SaveTransition::Manual(VarTransition::Close)) => {
                self.state.close = CloseState::Open;
            }
            _ => {}
        }
    }

    fn variables_edited(&mut self, now: f64) {
        let screen = &mut self.state.variables;
        screen.status = None;
        screen.autosave_due = self.state.settings.autosave.then_some(now + AUTOSAVE_DELAY);
    }

    fn resolve_variable_selection(&mut self, now: f64) {
        let screen = &mut self.state.variables;
        if let Some(click) = screen.value_click.take()
            && let Some(row) = screen.value_row(click.row)
            && let Some(index) = row.values().iter().position(|value| *value == click.value)
        {
            row.select(vars::Choice::Ordinary(index));
            self.variables_edited(now);
        }
    }

    fn variable_selection_tick(&mut self, ctx: &egui::Context, now: f64) {
        let Some(click) = &self.state.variables.value_click else {
            return;
        };
        // Resolve before drawing so a click on the toolbar sees the updated Save state.
        let interrupted = ctx.input(|input| {
            input.events.iter().any(|event| match event {
                egui::Event::PointerButton { pos, button, .. } => {
                    *button != egui::PointerButton::Primary || !click.rect.contains(*pos)
                }
                egui::Event::Key { pressed: true, .. } | egui::Event::AccessKitActionRequest(_) => {
                    true
                }
                _ => false,
            })
        });
        if now >= click.deadline || interrupted {
            self.resolve_variable_selection(now);
        } else {
            ctx.request_repaint_after(Duration::from_secs_f64(click.deadline - now));
        }
    }

    fn variables_action(&mut self, action: VariablesAction, now: f64) {
        match action {
            VariablesAction::SelectScope(scope) => {
                if scope != self.state.variables.scope || !self.state.variables.loaded {
                    self.variables_navigate(VarTransition::Scope(scope));
                }
            }
            VariablesAction::EditValue { row, index, chip } => {
                if self
                    .state
                    .variables
                    .value_click
                    .as_ref()
                    .is_some_and(|click| click.chip == chip)
                {
                    self.state.variables.value_click = None;
                }
                self.resolve_variable_selection(now);
                let scope = self.state.variables.scope;
                if let Some(row) = self.state.variables.value_row(row)
                    && let Some(value) = row.values().get(index)
                {
                    self.state.dialog = Some(Dialog::VariableValue {
                        scope,
                        row: row.key,
                        variable: row.name.clone(),
                        original: value.clone(),
                        value: value.clone(),
                        available: true,
                    });
                }
            }
            VariablesAction::Save => self.save_variables(),
            VariablesAction::Revert => {
                let scope = self.state.variables.scope;
                if self.state.variables.dirty() {
                    self.state.dialog =
                        Some(Dialog::revert_variables(scope, &self.scope_phrase(scope)));
                }
            }
            VariablesAction::ClearAll => {
                let scope = self.state.variables.scope;
                let count = self.state.variables.rows.len() + self.state.variables.secrets.len();
                if count > 0 {
                    self.state.dialog = Some(Dialog::clear_variables(
                        scope,
                        &self.scope_phrase(scope),
                        count,
                    ));
                }
            }
            VariablesAction::Edited => self.variables_edited(now),
            VariablesAction::NewEnvironment => {
                self.variables_navigate(VarTransition::NewEnvironment);
            }
            VariablesAction::RenameEnvironment(id) => {
                self.variables_navigate(VarTransition::RenameEnvironment(id));
            }
            VariablesAction::DeleteEnvironment(id) => {
                self.variables_navigate(VarTransition::DeleteEnvironment(id));
            }
            VariablesAction::RemoveCookie(index) => {
                let scope = self.state.variables.scope;
                if let Some(cookie) = self.state.variables.cookies.get(index).cloned() {
                    self.state.dialog = Some(Dialog::remove_cookie(
                        scope,
                        &cookie,
                        &self.jar_phrase(scope),
                    ));
                    self.state.variables.removing_cookie = Some(cookie);
                }
            }
            VariablesAction::ClearCookies => {
                let scope = self.state.variables.scope;
                let count = self.state.variables.cookies.len();
                if count > 0 {
                    self.state.dialog =
                        Some(Dialog::clear_cookies(scope, count, &self.jar_phrase(scope)));
                }
            }
            VariablesAction::ShareGlobals(share) => {
                if share != self.state.globals_shared {
                    self.variables_navigate(VarTransition::ShareGlobals(share));
                }
            }
        }
    }

    pub fn variables_dirty(&self) -> bool {
        self.state.variables.dirty()
    }

    // ---- settings -------------------------------------------------------------------------------

    fn load_settings(&mut self) {
        self.load_usage();
        let screen = &mut self.state.settings_screen;
        if screen.loading {
            return;
        }
        screen.loading = true;
        self.task(
            |db| kv::app_settings(db),
            |result| Message::SettingsLoaded(result.map_err(failure)),
        );
    }

    fn settings_loaded(&mut self, result: Result<AppSettings, Failure>) {
        let screen = &mut self.state.settings_screen;
        screen.loading = false;
        match result {
            Ok(settings) => {
                screen.form = SettingsForm::new(&settings);
                screen.baseline = Some(screen.form.clone());
                screen.base = settings;
                screen.refresh_status();
            }
            Err(error) => {
                screen.status = Some(SaveWord::Unavailable);
                self.request_status(
                    &format!("Settings could not be loaded: {error}"),
                    Tone::Error,
                );
            }
        }
    }

    /// Save the form; history retention applies to the new limits at once.
    fn save_settings(&mut self) {
        let screen = &mut self.state.settings_screen;
        if !screen.is_loaded() || screen.saving {
            return;
        }
        let form = screen.form.clone();
        let settings = form.apply(&screen.base);
        if let Err(error) = settings.validate() {
            screen.status = Some(SaveWord::Invalid);
            self.request_status(&format!("Settings not saved: {error}"), Tone::Error);
            self.settings_close_failed();
            return;
        }
        screen.saving = true;
        self.task(
            move |db| {
                kv::set_app_settings(db, &settings)?;
                executions::enforce_retention(
                    db,
                    settings.history_max_entries,
                    settings.history_max_bytes,
                )?;
                Ok(settings)
            },
            move |result| Message::SettingsSaved {
                form,
                result: result.map_err(failure),
            },
        );
    }

    fn settings_saved(&mut self, form: SettingsForm, result: Result<AppSettings, Failure>) {
        let screen = &mut self.state.settings_screen;
        screen.saving = false;
        match result {
            Ok(settings) => {
                screen.baseline = Some(form);
                screen.base = settings.clone();
                screen.status = None;
                if !settings.autosave {
                    self.state.autosave_due = None;
                    self.state.variables.autosave_due = None;
                    self.state.mocks.autosave_due = None;
                }
                self.state.settings = settings;
                // Retention may have dropped runs.
                if self.state.history.loaded {
                    self.load_history();
                } else {
                    self.load_usage();
                }
                if std::mem::take(&mut self.state.settings_screen.closing) {
                    self.mocks_transition(crate::mock_screen::Transition::Close);
                }
            }
            Err(error) => {
                screen.status = Some(SaveWord::Failed);
                self.request_status(&format!("Settings not saved: {error}"), Tone::Error);
                self.settings_close_failed();
            }
        }
    }

    /// Resolve settings before the mock configuration guard and final UI-state write.
    fn settings_close(&mut self) {
        if self.state.settings_screen.dirty() {
            self.state.settings_screen.closing = true;
            self.state.dialog = Some(Dialog::SettingsGuard);
        } else {
            self.mocks_transition(crate::mock_screen::Transition::Close);
        }
    }

    fn settings_close_failed(&mut self) {
        if std::mem::take(&mut self.state.settings_screen.closing) {
            self.state.close = CloseState::Open;
        }
    }

    fn settings_choice(&mut self, choice: GuardChoice) {
        match choice {
            GuardChoice::Save => self.save_settings(),
            GuardChoice::Discard => {
                let screen = &mut self.state.settings_screen;
                if let Some(baseline) = &screen.baseline {
                    screen.form = baseline.clone();
                }
                screen.refresh_status();
                screen.closing = false;
                self.mocks_transition(crate::mock_screen::Transition::Close);
            }
            GuardChoice::Cancel => self.settings_close_failed(),
        }
    }

    fn load_mocks(&mut self) {
        if self.state.mocks.loading || self.state.mocks.saving {
            return;
        }
        self.state.mocks.autosave_due = None;
        self.state.mocks.loading = true;
        let db = self.db.clone();
        self.bridge.spawn(move |_| async move {
            Message::MocksLoaded(imposter_app::mock::load(&db).await.map_err(failure))
        });
    }

    fn mocks_loaded(&mut self, result: Result<imposter_app::core::mock::MockConfig, Failure>) {
        let screen = &mut self.state.mocks;
        screen.loading = false;
        match result {
            Ok(config) => {
                screen.form = config.clone();
                screen.baseline = Some(config);
                screen.error = None;
            }
            Err(error) => screen.error = Some(error),
        }
    }

    fn save_mocks(&mut self, automatic: bool) {
        let screen = &mut self.state.mocks;
        if !screen.loaded() || screen.saving {
            return;
        }
        screen.autosave_due = None;
        let config = screen.form.clone();
        let problem = config.validate().err().map(failure).or_else(|| {
            if automatic {
                imposter_app::mock::script_problem(&config).map(failure)
            } else {
                None
            }
        });
        if let Some(problem) = problem {
            screen.error = Some(problem);
            self.mocks_save_failed();
            return;
        }
        screen.saving = true;
        screen.error = None;
        let db = self.db.clone();
        self.bridge.spawn(move |_| async move {
            let result = imposter_app::mock::save(&db, config.clone())
                .await
                .map_err(failure);
            Message::MocksSaved { config, result }
        });
    }

    fn mocks_saved(
        &mut self,
        config: imposter_app::core::mock::MockConfig,
        result: Result<(), Failure>,
    ) {
        let screen = &mut self.state.mocks;
        screen.saving = false;
        match result {
            Ok(()) => {
                screen.baseline = Some(config);
                screen.error = None;
                if let Some(next) = screen.pending.take() {
                    self.mocks_transition(match next {
                        SaveTransition::Automatic(next) | SaveTransition::Manual(next) => next,
                    });
                }
            }
            Err(error) => {
                screen.error = Some(error);
                self.mocks_save_failed();
            }
        }
    }

    fn mock_action(&mut self, action: crate::mock_screen::MockAction, now: f64) {
        use crate::mock_screen::MockAction;
        match action {
            MockAction::Edited => {
                let screen = &mut self.state.mocks;
                screen.error = None;
                screen.autosave_due = self.state.settings.autosave.then_some(now + AUTOSAVE_DELAY);
            }
            MockAction::Reload => self.mocks_transition(crate::mock_screen::Transition::Reload),
            MockAction::Stop => {
                if let Some(run) = &mut self.state.mocks.run {
                    run.stopping = true;
                    self.bridge.cancel(run.task);
                }
            }
            MockAction::Start => {
                let screen = &mut self.state.mocks;
                if self.state.close != CloseState::Open
                    || !screen.loaded()
                    || screen.dirty()
                    || screen.saving
                    || screen.loading
                    || screen.run.is_some()
                {
                    return;
                }
                let config = screen
                    .baseline
                    .clone()
                    .expect("loaded mock screen has a baseline");
                screen.generation += 1;
                let generation = screen.generation;
                let notify = self.bridge.notifier();
                // The log is called from the server's threads; the notifier is not `Sync`.
                let log = std::sync::Mutex::new(self.bridge.notifier());
                let run_config = config.clone();
                let task = self.bridge.spawn(move |cancel| async move {
                    let result = imposter_app::mock::run(
                        run_config,
                        move |address| {
                            notify(Message::MockListening {
                                generation,
                                address: format!("http://{address}"),
                            });
                        },
                        move |entry| {
                            let notify = log
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            notify(Message::MockLog {
                                generation,
                                entry: Box::new(entry),
                            });
                        },
                        cancel,
                    )
                    .await
                    .map_err(failure);
                    Message::MockStopped { generation, result }
                });
                screen.notice = None;
                screen.log.clear();
                screen.run = Some(crate::mock_screen::Run {
                    task,
                    config,
                    address: None,
                    stopping: false,
                });
            }
        }
    }

    // ---- load tests ------------------------------------------------------------------------

    fn load_action(&mut self, action: crate::load_screen::LoadAction, now: f64) {
        use crate::load_screen::LoadAction;
        match action {
            LoadAction::Choose => {
                let palette =
                    crate::palette::Palette::open(&self.state, crate::palette::Mode::LoadTarget);
                self.state.dialog = Some(Dialog::Palette(Box::new(palette)));
                self.load_request_index();
            }
            LoadAction::Show(index) => {
                if index < self.state.load.runs.len() {
                    self.state.load.shown = index;
                }
            }
            LoadAction::Stop => {
                if let Some(run) = &mut self.state.load.run {
                    run.stopping = true;
                    self.bridge.cancel(run.task);
                }
            }
            LoadAction::Start { confirmed } => self.load_start(confirmed, now),
        }
    }

    fn load_start(&mut self, confirmed: bool, now: f64) {
        if self.state.close != CloseState::Open || self.state.load.run.is_some() {
            return;
        }
        let Some(target) = self.state.load.target.clone() else {
            return;
        };
        let plan = match self.state.load.form.plan() {
            Ok(plan) => plan,
            Err(reason) => {
                self.state.load.error = Some(reason);
                return;
            }
        };
        // Many requests to production are worth a second look.
        let environment = self
            .state
            .active_environment
            .and_then(|id| self.state.environments.iter().find(|e| e.id == id));
        if !confirmed && let Some(environment) = environment.filter(|e| e.production) {
            self.state.dialog = Some(Dialog::start_load(
                &environment.name,
                plan.requests(),
                &target.name,
            ));
            return;
        }
        // What Send would send now when it is open; otherwise as stored.
        let open = if let Some(pane) = &self.state.editor
            && pane.editor.id() == Some(target.id)
        {
            if let Ok(request) = pane.editor.to_request() {
                Some(request)
            } else {
                self.state.load.error =
                    Some("Fix the request's settings on its Settings tab first".to_owned());
                return;
            }
        } else {
            None
        };
        let screen = &mut self.state.load;
        screen.generation += 1;
        screen.error = None;
        let generation = screen.generation;
        let progress = Arc::new(imposter_app::load::Progress::default());
        let shared = progress.clone();
        let db = self.db.clone();
        let id = target.id;
        let task = self.bridge.spawn(move |cancel| async move {
            let request = match open {
                Some(request) => request,
                None => match db.call(move |db| collections::request(db, id)).await {
                    Ok(Some(request)) => request,
                    Ok(None) => {
                        return Message::LoadFinished {
                            generation,
                            result: Err(NotSent {
                                message: "The request no longer exists".to_owned(),
                                unresolved: Vec::new(),
                                sign_in: false,
                            }),
                        };
                    }
                    Err(error) => {
                        return Message::LoadFinished {
                            generation,
                            result: Err(ExecuteError::Store(error).into()),
                        };
                    }
                },
            };
            let result = imposter_app::load::run(&db, request, plan, cancel, shared).await;
            Message::LoadFinished {
                generation,
                result: result.map_err(NotSent::from),
            }
        });
        screen.run = Some(crate::load_screen::Running {
            task,
            progress,
            started: now,
            plan,
            target,
            stopping: false,
        });
        let form = serde_json::to_value(&self.state.load.form).unwrap_or(Value::Null);
        self.write_ui_state(LOAD_KEY, form);
    }

    fn load_finished(
        &mut self,
        generation: u64,
        result: Result<imposter_app::load::Report, NotSent>,
    ) {
        let screen = &mut self.state.load;
        if generation != screen.generation {
            return;
        }
        let Some(run) = screen.run.take() else {
            return;
        };
        match result {
            Ok(report) => {
                let text = format!(
                    "Load test finished · {}",
                    crate::load_screen::rate_text(report.summary.per_second)
                );
                screen.finished(crate::load_screen::Finished {
                    target: run.target,
                    plan: run.plan,
                    report,
                    when: crate::viewer::clock_time(executor::now()),
                });
                self.status(&text);
            }
            Err(not_sent) => screen.error = Some(not_sent.message),
        }
    }

    fn run_action(&mut self, action: crate::run_screen::RunAction) {
        use crate::run_screen::RunAction;
        let screen = &mut self.state.run;
        match action {
            RunAction::Choose(target) => {
                if screen.run.is_none() {
                    screen.target = Some(target);
                }
            }
            RunAction::Show(index) => {
                if index < screen.runs.len() && screen.run.is_none() {
                    screen.shown = index;
                    screen.selected = None;
                    screen.pane = ResponsePane::default();
                }
            }
            RunAction::Select(index) => screen.select(index, self.state.appearance.preview_limit),
            RunAction::Stop => {
                if let Some(run) = &mut screen.run {
                    run.stopping = true;
                    self.bridge.cancel(run.task);
                }
            }
            RunAction::Start { confirmed } => self.run_start(confirmed),
        }
    }

    fn run_start(&mut self, confirmed: bool) {
        use crate::run_screen::EnvironmentChoice;
        if self.state.close != CloseState::Open || self.state.run.run.is_some() {
            return;
        }
        let Some(target) = self.state.run.target.clone() else {
            return;
        };
        let chosen = match self.state.run.environment {
            EnvironmentChoice::Active => self.state.active_environment,
            EnvironmentChoice::Chosen(id) => id,
        };
        let environment = chosen.and_then(|id| self.state.environments.iter().find(|e| e.id == id));
        // A whole run against production is worth a second look.
        if !confirmed && let Some(environment) = environment.filter(|e| e.production) {
            self.state.dialog = Some(Dialog::start_run(&environment.name, &target.label));
            return;
        }
        let environment_name =
            environment.map_or_else(|| "No environment".to_owned(), |e| e.name.clone());
        let screen = &mut self.state.run;
        screen.generation += 1;
        screen.selected = None;
        screen.pane = ResponsePane::default();
        let generation = screen.generation;
        let shared = Arc::new(std::sync::Mutex::new(Vec::new()));
        let pushed = shared.clone();
        let db = self.db.clone();
        let keep_going = screen.keep_going;
        let (collection, folder) = (target.collection, target.folder);
        let task = self.bridge.spawn(move |cancel| async move {
            let requests =
                match imposter_app::profile::select_under(&db, collection, folder, chosen).await {
                    Ok(requests) => requests,
                    Err(error) => {
                        return Message::RunFinished {
                            generation,
                            result: Err(error.to_string()),
                        };
                    }
                };
            let options = imposter_app::runner::Options {
                keep_going,
                record: Some((db, imposter_app::core::execution::Via::App)),
                headless: false,
            };
            imposter_app::runner::run(requests, options, cancel, |step| {
                if let Ok(mut steps) = pushed.lock() {
                    steps.push(step.clone());
                }
            })
            .await;
            Message::RunFinished {
                generation,
                result: Ok(()),
            }
        });
        screen.run = Some(crate::run_screen::Running {
            task,
            shared,
            steps: Vec::new(),
            target,
            environment: environment_name,
            stopping: false,
        });
    }

    fn run_finished(&mut self, generation: u64, result: Result<(), String>) {
        let screen = &mut self.state.run;
        if generation != screen.generation {
            return;
        }
        let Some(mut run) = screen.run.take() else {
            return;
        };
        run.drain();
        let ran_any = !run.steps.is_empty();
        let finished = crate::run_screen::FinishedRun {
            target: run.target,
            environment: run.environment,
            steps: run.steps,
            when: crate::viewer::clock_time(executor::now()),
            error: result.err(),
        };
        let text = match &finished.error {
            Some(error) => format!("Run not started · {error}"),
            None => format!(
                "Run finished · {}",
                crate::run_screen::summary(&finished.steps).1
            ),
        };
        screen.finished(finished);
        if ran_any {
            // Each request sent is in History now.
            if self.state.screen == Screen::History {
                self.load_history();
            }
            if let Some(id) = self.state.editor.as_ref().and_then(|pane| pane.editor.id()) {
                self.load_runs(id);
            }
        }
        self.status(&text);
    }

    fn mocks_transition(&mut self, next: crate::mock_screen::Transition) {
        use crate::mock_screen::Transition;
        let screen = &mut self.state.mocks;
        let automatic = self.state.settings.autosave && !matches!(next, Transition::Reload);
        let needs_save = screen.dirty() || (automatic && screen.saving);
        if !needs_save {
            match next {
                Transition::Reload => self.load_mocks(),
                Transition::Screen(next) => self.perform_screen_navigation(next),
                Transition::Close => self.finish_close(),
            }
        } else if automatic {
            screen.pending = Some(SaveTransition::Automatic(next));
            self.save_mocks(true);
        } else {
            self.mocks_ask(next);
        }
    }

    fn mocks_ask(&mut self, next: crate::mock_screen::Transition) {
        self.state.mocks.pending = Some(SaveTransition::Manual(next));
        self.state.dialog = Some(Dialog::MocksGuard);
    }

    fn mocks_save_failed(&mut self) {
        match self.state.mocks.pending.take() {
            Some(SaveTransition::Automatic(next)) => self.mocks_ask(next),
            Some(SaveTransition::Manual(crate::mock_screen::Transition::Close)) => {
                self.state.close = CloseState::Open;
            }
            _ => {}
        }
    }

    fn mocks_choice(&mut self, choice: GuardChoice) {
        let Some(SaveTransition::Manual(next)) = self.state.mocks.pending.take() else {
            return;
        };
        match choice {
            GuardChoice::Save => {
                self.state.mocks.pending = Some(SaveTransition::Manual(next));
                self.save_mocks(false);
            }
            GuardChoice::Cancel => {
                if matches!(next, crate::mock_screen::Transition::Close) {
                    self.state.close = CloseState::Open;
                }
            }
            GuardChoice::Discard => {
                let screen = &mut self.state.mocks;
                if let Some(base) = &screen.baseline {
                    screen.form = base.clone();
                }
                screen.error = None;
                screen.autosave_due = None;
                self.mocks_transition(next);
            }
        }
    }

    fn finish_close(&mut self) {
        self.state.close = CloseState::Flushing;
        self.flush_ui_state();
    }

    // ---- history --------------------------------------------------------------------------------

    /// Read how much history holds, after anything that may change it.
    fn load_usage(&mut self) {
        self.task(
            |db| executions::usage(db),
            |result| Message::HistoryUsage(result.map_err(failure)),
        );
    }

    fn load_history(&mut self) {
        self.load_usage();
        let history = &mut self.state.history;
        history.generation += 1;
        let generation = history.generation;
        let offset = history.offset;
        let filter = if history.only_current {
            // No open saved request: an id that matches nothing, so the list is empty.
            Some(
                self.state
                    .editor
                    .as_ref()
                    .and_then(|p| p.editor.id())
                    .unwrap_or(RequestId(-1)),
            )
        } else {
            None
        };
        history.status = Some(("Loading history…".into(), Tone::Muted));
        let query = imposter_app::filter::Query::parse_with(
            &history.filter,
            imposter_app::filter::HISTORY_FIELDS,
        );
        self.task(
            move |db| {
                if query.is_all() {
                    executions::page(db, filter, offset, HISTORY_PAGE)
                } else {
                    executions::search(db, filter, |row| query.matches(row), offset, HISTORY_PAGE)
                }
            },
            move |result| Message::HistoryPage {
                generation,
                result: result.map_err(failure),
            },
        );
    }

    fn history_page(&mut self, generation: u64, result: Result<Vec<ExecutionSummary>, Failure>) {
        if generation == 0 {
            self.load_usage();
        }
        let history = &mut self.state.history;
        // Generation 0 answers "clear all history", which always applies.
        if generation != 0 && generation != history.generation {
            return;
        }
        if generation == 0 {
            history.offset = 0;
        }
        match result {
            Ok(rows) => {
                let filtered = !history.filter.trim().is_empty();
                history.status = rows.is_empty().then(|| {
                    let text = if filtered {
                        "No matching executions"
                    } else {
                        "No executions yet"
                    };
                    (text.to_owned(), Tone::Muted)
                });
                history.rows = rows;
                history.loaded = true;
                if history
                    .selected
                    .is_some_and(|id| !history.rows.iter().any(|r| r.id == id))
                {
                    history.selected = None;
                    history.record = None;
                    history.request = None;
                    history.response = ResponsePane::default();
                }
            }
            Err(error) => {
                history.status = Some((format!("History unavailable: {error}"), Tone::Error));
            }
        }
    }

    fn history_action(&mut self, action: HistoryAction) {
        match action {
            HistoryAction::Refresh | HistoryAction::Filtered => {
                self.state.history.offset = 0;
                self.load_history();
            }
            HistoryAction::Newer => {
                self.state.history.offset = self.state.history.offset.saturating_sub(HISTORY_PAGE);
                self.load_history();
            }
            HistoryAction::Older => {
                if self.state.history.rows.len() as u64 == HISTORY_PAGE {
                    self.state.history.offset += HISTORY_PAGE;
                    self.load_history();
                }
            }
            HistoryAction::OnlyCurrent(only) => {
                self.state.history.only_current = only;
                self.state.history.offset = 0;
                self.load_history();
            }
            HistoryAction::Select(id) => {
                self.state.history.selected = Some(id);
                self.state.history.record = None;
                self.state.history.opened = None;
                self.task(
                    move |db| executions::execution(db, id),
                    move |result| Message::HistoryRecord {
                        id,
                        result: result.map(|r| r.map(Box::new)).map_err(failure),
                    },
                );
            }
            HistoryAction::Restore => {
                if let Some(record) = &self.state.history.record {
                    let draft = record.restore();
                    self.navigate(Navigation::Restore {
                        request: Box::new(draft),
                        status: "Restored a draft from History",
                        response: Some(Box::new(record.response.clone())),
                    });
                }
            }
            HistoryAction::CopyCurl => {
                if let Some(record) = &self.state.history.record {
                    match executor::recorded_curl(record) {
                        Ok(command) => {
                            self.state.clipboard = Some(command);
                            self.state.history.status = Some((
                                if record.settings.host_identities.is_empty() {
                                    "Copied redacted cURL"
                                } else {
                                    executor::CURL_IDENTITY_NOTICE
                                }
                                .into(),
                                Tone::Ok,
                            ));
                        }
                        Err(error) => self.error("Copy as curl failed", error.to_string()),
                    }
                }
            }
            HistoryAction::Clear => {
                let executions = self.state.history.usage.map(|u| u.entries);
                self.state.dialog = Some(Dialog::clear_history(executions));
            }
            HistoryAction::OpenResult => {
                self.navigate_screen(ScreenNavigation::OpenResult);
            }
            HistoryAction::CloseResult => {
                let history = &mut self.state.history;
                history.opened = None;
                history.request = None;
                history.response = ResponsePane::default();
            }
            HistoryAction::ResultStep(step) => {
                let history = &mut self.state.history;
                if let Some(opened) = &mut history.opened {
                    opened.step = step;
                    show_result_step(history, self.state.appearance.preview_limit);
                }
            }
        }
    }

    // ---- closing --------------------------------------------------------------------------

    /// Begin the close sequence: stop the running request, let background work finish,
    /// resolve unsaved changes, write UI state, then close.
    pub fn request_close(&mut self) {
        if self.state.close != CloseState::Open {
            return;
        }
        self.dismiss_production_send();
        self.state.pending_send = None;
        if let Some(click) = &self.state.variables.value_click {
            self.resolve_variable_selection(click.deadline);
        }
        self.mock_action(crate::mock_screen::MockAction::Stop, 0.0);
        self.load_action(crate::load_screen::LoadAction::Stop, 0.0);
        self.run_action(crate::run_screen::RunAction::Stop);
        self.state.close = CloseState::Draining;
        self.state.autosave_due = None;
        if let Some(execution) = &self.state.execution {
            self.bridge.cancel(execution.task);
        }
    }

    fn close_tick(&mut self, ctx: &egui::Context) {
        match self.state.close {
            CloseState::Draining if self.bridge.running() == 0 => {
                // Unsaved or failed edits are resolved by the same guard as any navigation.
                self.state.close = CloseState::Guarding;
                self.navigate(Navigation::Close);
            }
            CloseState::Draining => ctx.request_repaint_after(Duration::from_millis(30)),
            CloseState::Ready => ctx.send_viewport_cmd(ViewportCommand::Close),
            CloseState::Open | CloseState::Guarding | CloseState::Flushing => {}
        }
    }

    fn remember_window(&mut self, ctx: &egui::Context) {
        let (outer, inner, maximized) = ctx.input(|i| {
            (
                i.viewport().outer_rect,
                i.viewport().inner_rect,
                i.viewport().maximized,
            )
        });
        if let (Some(outer), Some(inner)) = (outer, inner) {
            let maximized = maximized.unwrap_or(false);
            // Keep the normal size while maximized, so restoring un-maximizes to it.
            if !maximized || self.window.is_none() {
                self.window = Some(WindowState {
                    x: outer.min.x,
                    y: outer.min.y,
                    width: inner.width(),
                    height: inner.height(),
                    maximized,
                });
            } else if let Some(window) = &mut self.window {
                window.maximized = true;
            }
        }
    }

    fn flush_ui_state(&mut self) {
        let layout = self.state.layout.to_stored();
        let last = serde_json::to_value(Last {
            collection_id: self.state.collection,
            request_id: self.state.editor.as_ref().and_then(|pane| pane.editor.id()),
        })
        .unwrap_or(Value::Null);
        let draft = self
            .state
            .editor
            .as_ref()
            .filter(|pane| pane.editor.is_draft())
            .and_then(|pane| pane.editor.to_request().ok())
            .map_or(Value::Null, |request| {
                serde_json::to_value(request).unwrap_or(Value::Null)
            });
        let window = self
            .window
            .and_then(|w| serde_json::to_value(w).ok())
            .unwrap_or(Value::Null);
        let db = self.db.clone();
        self.bridge.spawn(move |_| async move {
            let result = db
                .call(move |tx| {
                    kv::set(tx, Table::UiState, LAYOUT_KEY, &layout)?;
                    kv::set(tx, Table::UiState, LAST_KEY, &last)?;
                    kv::set(tx, Table::UiState, DRAFT_KEY, &draft)?;
                    if !window.is_null() {
                        kv::set(tx, Table::UiState, WINDOW_KEY, &window)?;
                    }
                    Ok(())
                })
                .await;
            Message::Flushed(result.map_err(failure))
        });
    }
}

/// `path` relative to `folder` when it lies inside it, with `/` between its parts on every
/// OS so the request reads the same in any checkout.
fn relative_to(folder: &std::path::Path, path: &std::path::Path) -> Option<String> {
    // By name only: the UI thread reads no files to canonicalize them.
    let inside = path.strip_prefix(folder).ok()?;
    let parts: Vec<String> = inside
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

impl ImposterApp {
    fn pane(&mut self, kind: PaneKind) -> &mut ResponsePane {
        match kind {
            PaneKind::Request => &mut self.state.response,
            PaneKind::History => &mut self.state.history.response,
            PaneKind::Run => &mut self.state.run.pane,
        }
    }

    /// Start the filter runs the response viewers need; parsing large bodies stays off the UI
    /// thread.
    fn start_filters(&mut self) {
        for kind in [PaneKind::Request, PaneKind::History, PaneKind::Run] {
            let Some(job) = self.pane(kind).filter_job() else {
                continue;
            };
            self.bridge.spawn(move |_| async move {
                let FilterJob {
                    shown,
                    query,
                    source,
                    limit,
                } = job;
                let asked = query.clone();
                let done =
                    match imposter_app::runtime::compute(move || source.run(&query, limit)).await {
                        Ok((document, result)) => Filtered {
                            shown,
                            query: asked,
                            document: Some(document),
                            result,
                        },
                        Err(error) => Filtered {
                            shown,
                            query: asked,
                            document: None,
                            result: Err(format!("Filtering failed: {error}")),
                        },
                    };
                Message::Filtered(kind, Box::new(done))
            });
        }
    }
}

impl eframe::App for ImposterApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        for message in self.bridge.drain() {
            self.apply(message);
        }
        if ctx.input(|i| i.viewport().close_requested()) && self.state.close != CloseState::Ready {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.request_close();
        }
        // Coming back to the window checks the folder too: a watcher can miss events (a
        // network drive), and an editor elsewhere may have just saved.
        let focused = ctx.input(|i| i.viewport().focused);
        if focused == Some(true) && self.focused == Some(false) {
            self.reload_folder();
        }
        if focused.is_some() {
            self.focused = focused;
        }
        self.remember_window(ctx);
        self.close_tick(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if self.applied != Some(self.state.appearance) {
            theme::apply(
                ui.ctx(),
                self.state.appearance.theme,
                self.state.appearance.density,
            );
            // The root `Ui` copied the old style when the frame began; without this the
            // frame mixes egui's old visuals with the new palette.
            ui.set_style(ui.ctx().global_style());
            ui.ctx().request_repaint();
            self.applied = Some(self.state.appearance);
        }
        theme::begin_frame(ui.ctx());
        let now = ui.input(|i| i.time);
        self.variable_selection_tick(ui.ctx(), now);
        crate::workspace::draw(self, ui);
        for action in std::mem::take(&mut self.state.actions) {
            self.handle(action, now);
        }
        self.start_filters();
        if let Some(dialog) = &mut self.state.dialog {
            if let Dialog::VariableValue {
                scope,
                row,
                original,
                available,
                ..
            } = dialog
            {
                let screen = &mut self.state.variables;
                *available = screen.scope == *scope
                    && screen
                        .value_row(*row)
                        .is_some_and(|row| row.values().contains(original));
            }
            let outcome = dialog.show(ui.ctx());
            self.dialog_outcome(outcome, now);
        }
        // Draw the fields and handle input before checking for edits or a change in focus.
        self.autosave_tick(ui.ctx(), now);
        if let Some(text) = self.state.clipboard.take() {
            ui.ctx().copy_text(text);
        }
        if let Some(started) = self.first_frame.take() {
            tracing::info!(elapsed_ms = started.elapsed().as_millis(), "first frame");
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if !self.bridge.shutdown(SHUTDOWN_GRACE) {
            tracing::warn!("background work did not finish before exit");
        }
        if let Some(store) = self.store.take()
            && let Err(error) = store.close()
        {
            tracing::error!(%error, "closing the database failed");
        }
    }
}

fn native_export_dialog() -> FileDialog {
    FileDialog::Save {
        title: "Export collection",
        name: "collection.imposter.json",
        filter: Some(("Native", "json")),
    }
}

#[cfg(test)]
mod status_tests {
    use super::*;

    fn line(lasting: Lasting) -> StatusLine {
        StatusLine {
            text: "x".into(),
            tone: Tone::Muted,
            lasting,
        }
    }

    #[test]
    fn passing_messages_fade_from_when_they_are_first_shown() {
        let mut passing = line(Lasting::For {
            seconds: STATUS_SECONDS,
            shown_at: None,
        });
        assert!(passing.applies(1, Screen::Requests, 100.0));
        assert!(
            passing.applies(9, Screen::History, 105.9),
            "screens do not matter"
        );
        assert!(!passing.applies(9, Screen::History, 106.0));
    }

    #[test]
    fn request_messages_last_while_the_request_and_screen_do() {
        let mut about = line(Lasting::While {
            generation: 3,
            screen: Screen::Requests,
        });
        assert!(about.applies(3, Screen::Requests, 1e9), "no time limit");
        assert!(!about.applies(4, Screen::Requests, 0.0), "another request");
        assert!(!about.applies(3, Screen::Mocks, 0.0), "another screen");
    }
}

#[cfg(test)]
mod filter_tests {
    use super::*;

    fn json(body: &str) -> Response {
        Response {
            status: 200,
            headers: vec![("content-type".into(), "application/json".into())],
            body: body.as_bytes().to_vec(),
            ..Response::default()
        }
    }

    fn finish(job: FilterJob) -> Filtered {
        let (document, result) = job.source.run(&job.query, job.limit);
        Filtered {
            shown: job.shown,
            query: job.query,
            document: Some(document),
            result,
        }
    }

    #[test]
    fn one_run_at_a_time_and_the_newest_query_follows() {
        let mut pane = ResponsePane::default();
        pane.show(
            json(r#"{"a":1,"b":2}"#),
            crate::viewer::PreviewLimit::default(),
        );
        assert!(pane.filter_job().is_none(), "closed");
        pane.filter.open();
        assert!(pane.filter_job().is_none(), "no query yet");
        pane.filter.query = "$.a".into();
        let first = pane.filter_job().unwrap();
        assert!(matches!(
            first.source,
            crate::viewer::FilterSource::Body { .. }
        ));
        pane.filter.query = "$.b".into();
        assert!(pane.filter_job().is_none(), "one run in flight");
        assert!(pane.filter.stale());

        pane.filtered(finish(first));
        assert_eq!(pane.filter.result.as_ref().unwrap().0, "$.a");
        let second = pane.filter_job().unwrap();
        assert_eq!(second.query, "$.b");
        assert!(
            matches!(second.source, crate::viewer::FilterSource::Parsed(_)),
            "the body is parsed once"
        );
        pane.filtered(finish(second));
        assert!(!pane.filter.stale());
        assert!(pane.filter_job().is_none(), "nothing left to do");
        assert_eq!(
            pane.filter.shown().unwrap().as_ref().unwrap().text,
            "[\n  2\n]"
        );
    }

    #[test]
    fn the_results_tab_gives_way_when_a_response_has_no_checks() {
        use imposter_app::core::check::{Check, CheckResult, Op, Verdict};
        let mut pane = ResponsePane::default();
        let mut checked = json("{}");
        checked.checks = vec![CheckResult {
            check: Check::new(
                imposter_app::core::select::Selector::Status,
                Op::Equals,
                "200",
            ),
            verdict: Verdict::Passed,
            actual: Some("200".into()),
        }];
        pane.show(checked.clone(), crate::viewer::PreviewLimit::default());
        pane.tab = ResponseTab::Tests;
        pane.show(checked, crate::viewer::PreviewLimit::default());
        assert_eq!(pane.tab, ResponseTab::Tests);
        pane.show(json("{}"), crate::viewer::PreviewLimit::default());
        assert_eq!(pane.tab, ResponseTab::Body);
    }

    #[test]
    fn a_result_for_an_earlier_response_is_dropped() {
        let mut pane = ResponsePane::default();
        pane.show(json(r#"{"a":1}"#), crate::viewer::PreviewLimit::default());
        pane.filter.open();
        pane.filter.query = "$.a".into();
        let old = pane.filter_job().unwrap();
        pane.show(json(r#"{"a":2}"#), crate::viewer::PreviewLimit::default());
        let current = pane.filter_job().unwrap();
        pane.filtered(finish(old));
        assert!(
            pane.filter.result.is_none(),
            "the old body's result is ignored"
        );
        pane.filtered(finish(current));
        assert_eq!(
            pane.filter.shown().unwrap().as_ref().unwrap().text,
            "[\n  2\n]"
        );

        pane.filter.close();
        assert!(pane.filter.shown().is_none());
        assert!(pane.filter_job().is_none());
    }

    #[test]
    fn a_failed_run_keeps_its_query_and_parses_again_next_time() {
        let mut pane = ResponsePane::default();
        pane.show(json(r#"{"a":1}"#), crate::viewer::PreviewLimit::default());
        pane.filter.open();
        pane.filter.query = "$.a".into();
        let job = pane.filter_job().unwrap();
        pane.filtered(Filtered {
            shown: job.shown,
            query: job.query,
            document: None,
            result: Err("Filtering failed: boom".into()),
        });
        assert!(
            pane.filter_job().is_none(),
            "the same query is not retried in a loop"
        );
        pane.filter.query = "$".into();
        assert!(matches!(
            pane.filter_job().unwrap().source,
            crate::viewer::FilterSource::Body { .. }
        ));
    }
}

#[cfg(test)]
mod branding_tests {
    use super::*;

    #[test]
    fn native_exports_suggest_the_new_extension() {
        let FileDialog::Save { name, filter, .. } = native_export_dialog() else {
            panic!("native export needs a save dialog");
        };
        assert_eq!(name, "collection.imposter.json");
        assert_eq!(filter, Some(("Native", "json")));
    }
}

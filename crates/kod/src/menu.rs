//! The menus: in the title bar, or at the top of the screen on macOS.

use kod_core::command::Command;
use rune::{MenuItem, Tx};

use crate::app::App;
use crate::view::shortcut;

/// `None` is a line between two groups.
type Entries = &'static [Option<Command>];

const FILE: Entries = &[
    Some(Command::NewFile),
    None,
    Some(Command::OpenFile),
    Some(Command::OpenFolder),
    Some(Command::OpenRecent),
    None,
    Some(Command::Save),
    Some(Command::SaveAs),
    None,
    Some(Command::CloseTab),
    None,
    Some(Command::OpenSettings),
    Some(Command::OpenSettingsFile),
    Some(Command::OpenShortcuts),
    Some(Command::CheckUpdates),
    Some(Command::About),
];

/// What macOS already has in its own menus.
const FILE_END: Entries = &[Some(Command::Quit)];
const EDIT_START: Entries = &[
    Some(Command::Undo),
    Some(Command::Redo),
    None,
    Some(Command::Cut),
    Some(Command::Copy),
    Some(Command::Paste),
    Some(Command::SelectAll),
    None,
];

const EDIT: Entries = &[
    Some(Command::Find),
    Some(Command::Replace),
    Some(Command::FindNext),
    Some(Command::FindPrevious),
    Some(Command::SearchFolder),
    Some(Command::ReplaceInFolder),
    None,
    Some(Command::ToggleComment),
    Some(Command::Format),
    Some(Command::Rename),
    Some(Command::FixProblem),
    None,
    Some(Command::UndoAgent),
    Some(Command::RedoAgent),
];

const SELECTION: Entries = &[
    Some(Command::SelectNext),
    Some(Command::SkipNext),
    Some(Command::SelectAllMatches),
    Some(Command::UndoSelection),
    None,
    Some(Command::AddCaretAbove),
    Some(Command::AddCaretBelow),
    Some(Command::CaretsAtLineEnds),
    Some(Command::SelectLine),
    None,
    Some(Command::MoveLineUp),
    Some(Command::MoveLineDown),
    Some(Command::CopyLineUp),
    Some(Command::CopyLineDown),
    Some(Command::DeleteLine),
    Some(Command::JoinLines),
    Some(Command::SortLines),
];

const VIEW: Entries = &[
    Some(Command::ShowCommands),
    None,
    Some(Command::ToggleSidebar),
    Some(Command::ToggleWrap),
    Some(Command::ToggleMinimap),
    Some(Command::TogglePreview),
    Some(Command::RefreshFiles),
    None,
    Some(Command::FollowAgent),
    Some(Command::ClearHighlights),
    None,
    Some(Command::Fold),
    Some(Command::Unfold),
    Some(Command::FoldAll),
    Some(Command::UnfoldAll),
    None,
    Some(Command::ChooseLanguage),
    Some(Command::ChooseTheme),
    Some(Command::ChooseFont),
    Some(Command::SwitchAppearance),
    None,
    Some(Command::ZoomIn),
    Some(Command::ZoomOut),
    Some(Command::ResetZoom),
    None,
    Some(Command::SplitRight),
    Some(Command::SplitDown),
    Some(Command::MoveTab),
    Some(Command::NextPane),
    Some(Command::JoinPanes),
    None,
    Some(Command::NextTab),
    Some(Command::PreviousTab),
];

const GO: Entries = &[
    Some(Command::GoBack),
    Some(Command::GoForward),
    None,
    Some(Command::GoToFile),
    Some(Command::GoToLine),
    Some(Command::GoToSymbol),
    Some(Command::GoToFolderSymbol),
    None,
    Some(Command::GoToDefinition),
    Some(Command::GoToTypeDefinition),
    Some(Command::GoToImplementations),
    Some(Command::GoToReferences),
    Some(Command::PeekDefinition),
    Some(Command::PeekReferences),
    None,
    Some(Command::FindReferences),
    Some(Command::FindImplementations),
    Some(Command::ShowCallers),
    Some(Command::ShowCalls),
    None,
    Some(Command::GoToBracket),
    Some(Command::NextProblem),
];

const GIT: Entries = &[
    Some(Command::ShowGit),
    Some(Command::GitGraph),
    None,
    Some(Command::OpenChanges),
    Some(Command::OlderChange),
    Some(Command::NewerChange),
    Some(Command::FileHistory),
    None,
    Some(Command::StageChange),
    Some(Command::DiscardChange),
    Some(Command::StageFile),
    Some(Command::UnstageFile),
    Some(Command::StageAll),
    Some(Command::UnstageAll),
    Some(Command::Commit),
    None,
    Some(Command::SwitchBranch),
    Some(Command::NewBranch),
    Some(Command::MergeBranch),
    Some(Command::RebaseOnto),
    Some(Command::EditCommits),
    None,
    Some(Command::GoOn),
    Some(Command::SkipCommit),
    Some(Command::Abort),
    Some(Command::NextConflict),
    None,
    Some(Command::Stash),
    Some(Command::ApplyStash),
    Some(Command::PopStash),
    None,
    Some(Command::GitFetch),
    Some(Command::GitPull),
    Some(Command::GitPush),
    Some(Command::ForcePush),
];

const DEBUG: Entries = &[
    Some(Command::RunHere),
    Some(Command::DebugHere),
    None,
    Some(Command::Debug),
    Some(Command::PauseProgram),
    Some(Command::StopDebugging),
    Some(Command::RestartDebugging),
    None,
    Some(Command::StepOver),
    Some(Command::StepInto),
    Some(Command::StepOut),
    None,
    Some(Command::ToggleBreakpoint),
    Some(Command::BreakpointCondition),
    Some(Command::ShowBreakpoints),
    Some(Command::RemoveBreakpoints),
    None,
    Some(Command::ToggleDebugPanel),
];

const TERMINAL: Entries = &[
    Some(Command::NewTerminal),
    Some(Command::ToggleTerminal),
    Some(Command::MaximizeTerminal),
    Some(Command::CloseTerminal),
];

const ROOM: Entries = &[
    Some(Command::CreateRoom),
    Some(Command::JoinRoom),
    None,
    Some(Command::ToggleRoom),
    Some(Command::CopyInvitation),
    Some(Command::SaveCopy),
    Some(Command::LeaveRoom),
];

pub fn items(enabled: impl Fn(Command) -> bool) -> Vec<MenuItem<App>> {
    let own = !cfg!(target_os = "macos");
    let menus = [
        ("File", 'f', true, FILE),
        ("File", 'f', own, FILE_END),
        ("Edit", 'e', own, EDIT_START),
        ("Edit", 'e', true, EDIT),
        ("Selection", 's', true, SELECTION),
        ("View", 'v', true, VIEW),
        ("Go", 'g', true, GO),
        ("Git", 'i', true, GIT),
        ("Debug", 'd', true, DEBUG),
        ("Terminal", 't', true, TERMINAL),
        ("Room", 'r', true, ROOM),
    ];
    let mut items = Vec::new();
    for (menu, key, _, entries) in menus.into_iter().filter(|(_, _, shown, _)| *shown) {
        for entry in entries {
            let item = match *entry {
                Some(command) => {
                    MenuItem::with_action(command.title(), move |app: &mut App, tx: &mut Tx| {
                        app.run(command, tx)
                    })
                    .id(command.id())
                    // Only shown: `App::on_key` handles the keys.
                    .shortcut_hint(shortcut(command))
                    .enabled(enabled(command))
                }
                None => MenuItem::separator(),
            };
            items.push(item.menu(menu).menu_access_key(key));
        }
    }
    items
}

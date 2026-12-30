//! Everything the user can ask the editor to do, by name.

macro_rules! commands {
    ($($variant:ident, $id:literal, $title:literal, [$($key:literal),*];)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Command {
            $($variant,)*
        }

        impl Command {
            pub const ALL: &[Command] = &[$(Command::$variant,)*];

            /// The stable name settings and plugins refer to.
            pub fn id(self) -> &'static str {
                match self { $(Command::$variant => $id,)* }
            }

            pub fn from_id(id: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|command| command.id() == id)
            }

            pub fn title(self) -> &'static str {
                match self { $(Command::$variant => $title,)* }
            }

            /// The default shortcuts. `mod` is Cmd on macOS and Ctrl elsewhere.
            pub fn keys(self) -> &'static [&'static str] {
                match self {
                    // Alt+Left moves by a word there.
                    Command::GoBack if cfg!(target_os = "macos") => &["ctrl+-"],
                    Command::GoForward if cfg!(target_os = "macos") => &["ctrl+shift+-"],
                    Command::Replace if cfg!(target_os = "macos") => &["mod+alt+f"],
                    // Alt types other letters there.
                    Command::FindCase if cfg!(target_os = "macos") => &["mod+alt+c"],
                    Command::FindWord if cfg!(target_os = "macos") => &["mod+alt+w"],
                    Command::ToggleWrap if cfg!(target_os = "macos") => &["mod+alt+z"],
                    Command::FindRegex if cfg!(target_os = "macos") => &["mod+alt+r"],
                    $(Command::$variant => &[$($key),*],)*
                }
            }

            /// Whether it is for the text of a document. Its keys do something else, or nothing,
            /// while the terminal or a text field has the focus.
            pub fn is_for_text(self) -> bool {
                use Command::*;
                matches!(self, SelectNext | SkipNext | SelectAllMatches | UndoSelection | AddCaretAbove | AddCaretBelow | CaretsAtLineEnds | SelectLine | GoToBracket | MoveLineUp | MoveLineDown | CopyLineUp | CopyLineDown | DeleteLine | InsertLineBelow | InsertLineAbove | JoinLines | IndentLines | OutdentLines | SortLines | SortLinesDown | RemoveDuplicateLines | TrimLineEnds | Fold | Unfold | ToggleFold | FoldAll | UnfoldAll | UpperCase | LowerCase | TitleCase)
            }

            /// Whether it only works while searching.
            pub fn is_for_find(self) -> bool {
                self.id().starts_with("find.")
            }

            /// Whether it is for a file with conflicts.
            pub fn is_for_conflicts(self) -> bool {
                self.id().starts_with("conflict.")
            }

            /// Whether it hides or shows a part of the text.
            pub fn is_for_folds(self) -> bool {
                self.id().starts_with("fold.")
            }

            /// Whether it is about the panes with editors.
            pub fn is_for_panes(self) -> bool {
                self.id().starts_with("pane.")
            }

            /// The pane that it goes to, counted from 0.
            pub fn pane(self) -> Option<usize> {
                let number: usize = self.id().strip_prefix("pane.go_")?.parse().ok()?;
                number.checked_sub(1)
            }

            /// Whether it is about working with others.
            pub fn is_for_rooms(self) -> bool {
                self.id().starts_with("room.")
            }

            /// Whether it is about running a program in a debugger.
            pub fn is_for_debugger(self) -> bool {
                self.id().starts_with("debug.")
            }

            /// Whether it is for what is selected in the file tree.
            pub fn is_for_files(self) -> bool {
                use Command::*;
                matches!(self, NewFileHere | NewFolder | CutFiles | CopyFiles | PasteFiles | RenameFile | DeleteFiles | RevealFile)
            }

            /// The shortcut to show next to the title.
            pub fn shown_key(self) -> Option<&'static str> {
                match self {
                    // Text fields handle these themselves, so they are not in `keys`.
                    Command::Undo => Some("mod+z"),
                    Command::Redo => Some("mod+shift+z"),
                    Command::Cut | Command::CutFiles => Some("mod+x"),
                    Command::Copy | Command::CopyFiles => Some("mod+c"),
                    Command::Paste | Command::PasteFiles => Some("mod+v"),
                    // These work while the tree has the focus.
                    Command::RenameFile => Some("f2"),
                    Command::DeleteFiles if cfg!(target_os = "macos") => Some("mod+backspace"),
                    Command::DeleteFiles => Some("delete"),
                    Command::SelectAll => Some("mod+a"),
                    _ => self.keys().first().copied(),
                }
            }
        }
    };
}

commands! {
    NewFile, "file.new", "New File", ["mod+n"];
    OpenFile, "file.open", "Open File", ["mod+o"];
    OpenFolder, "workspace.open", "Open Folder", ["mod+shift+o"];
    OpenRecent, "workspace.recent", "Open Recent Folder", [];
    Save, "file.save", "Save", ["mod+s"];
    SaveAs, "file.save_as", "Save As", ["mod+shift+s"];
    NewFileHere, "files.new_file", "New File in Folder", [];
    NewFolder, "files.new_folder", "New Folder", [];
    CutFiles, "files.cut", "Cut File", [];
    CopyFiles, "files.copy", "Copy File", [];
    PasteFiles, "files.paste", "Paste File", [];
    RenameFile, "files.rename", "Rename File", [];
    DeleteFiles, "files.delete", "Delete File", [];
    RevealFile, "files.reveal", "Show in File Manager", [];
    CloseTab, "tab.close", "Close Tab", ["mod+w"];
    CloseOtherTabs, "tab.close_others", "Close Other Tabs", [];
    CloseTabsRight, "tab.close_right", "Close Tabs to the Right", [];
    CloseTabsLeft, "tab.close_left", "Close Tabs to the Left", [];
    CloseSavedTabs, "tab.close_saved", "Close Saved Tabs", [];
    CloseAllTabs, "tab.close_all", "Close All Tabs", [];
    KeepTab, "tab.keep", "Keep Tab Open", [];
    CopyPath, "file.copy_path", "Copy Path", [];
    CopyRelativePath, "file.copy_relative_path", "Copy Relative Path", [];
    SplitRight, "pane.split_right", "Split Right", ["mod+\\"];
    SplitDown, "pane.split_down", "Split Down", ["mod+shift+j"];
    MoveTab, "pane.move", "Move to Next Split", [];
    NextPane, "pane.next", "Go to Next Split", [];
    GoToPane1, "pane.go_1", "Go to Split 1", ["mod+1"];
    GoToPane2, "pane.go_2", "Go to Split 2", ["mod+2"];
    GoToPane3, "pane.go_3", "Go to Split 3", ["mod+3"];
    GoToPane4, "pane.go_4", "Go to Split 4", ["mod+4"];
    GoToPane5, "pane.go_5", "Go to Split 5", ["mod+5"];
    GoToPane6, "pane.go_6", "Go to Split 6", ["mod+6"];
    GoToPane7, "pane.go_7", "Go to Split 7", ["mod+7"];
    GoToPane8, "pane.go_8", "Go to Split 8", ["mod+8"];
    GoToPane9, "pane.go_9", "Go to Split 9", ["mod+9"];
    JoinPanes, "pane.join", "Join All Splits", [];
    NextTab, "tab.next", "Next Tab", ["ctrl+tab", "ctrl+pagedown"];
    PreviousTab, "tab.previous", "Previous Tab", ["ctrl+shift+tab", "ctrl+pageup"];
    Undo, "edit.undo", "Undo", [];
    Redo, "edit.redo", "Redo", [];
    Cut, "edit.cut", "Cut", [];
    Copy, "edit.copy", "Copy", [];
    Paste, "edit.paste", "Paste", [];
    SelectAll, "edit.select_all", "Select All", [];
    Find, "edit.find", "Find", ["mod+f"];
    Replace, "edit.replace", "Replace", ["mod+h"];
    FindCase, "find.case", "Match Case", ["alt+c"];
    FindWord, "find.word", "Match Whole Word", ["alt+w"];
    FindRegex, "find.regex", "Use Regular Expression", ["alt+r"];
    ReplaceAll, "find.replace_all", "Replace All", ["mod+alt+enter"];
    FindNext, "edit.find_next", "Find Next", ["f3"];
    FindPrevious, "edit.find_previous", "Find Previous", ["shift+f3"];
    GoToLine, "edit.go_to_line", "Go to Line", ["ctrl+g"];
    GoToFile, "workspace.go_to_file", "Go to File", ["mod+p"];
    GoToSymbol, "go.symbol", "Go to Symbol in File", ["mod+r"];
    GoToFolderSymbol, "go.folder_symbol", "Go to Symbol in Folder", ["mod+t"];
    SearchFolder, "workspace.search", "Search in Folder", ["mod+shift+f"];
    ReplaceInFolder, "workspace.replace", "Replace in Folder", ["mod+shift+h"];
    ShowCommands, "view.commands", "Show Commands", ["mod+shift+p", "f1"];
    Complete, "edit.complete", "Show Completions", ["ctrl+space"];
    ShowParameters, "edit.parameters", "Show Parameters", ["mod+shift+space"];
    Rename, "edit.rename", "Rename", ["f2"];
    FixProblem, "edit.fix", "Fix or Change", ["mod+."];
    Refactor, "edit.refactor", "Refactor", ["mod+shift+r"];
    SourceAction, "edit.source_action", "Source Action", [];
    Format, "edit.format", "Format File", ["shift+alt+f"];
    FormatSelection, "edit.format_selection", "Format Selection", [];
    GoToDefinition, "go.definition", "Go to Definition", ["f12"];
    GoToTypeDefinition, "go.type_definition", "Go to Type Definition", [];
    GoToImplementations, "go.implementations", "Go to Implementations", ["mod+f12"];
    GoToReferences, "go.to_references", "Go to References", ["shift+f12"];
    PeekDefinition, "peek.definition", "Peek Definition", ["alt+f12"];
    PeekTypeDefinition, "peek.type_definition", "Peek Type Definition", [];
    PeekImplementations, "peek.implementations", "Peek Implementations", ["mod+shift+f12"];
    PeekReferences, "peek.references", "Peek References", [];
    FindReferences, "go.references", "Find All References", ["shift+alt+f12"];
    FindImplementations, "go.all_implementations", "Find All Implementations", [];
    ShowCallers, "go.callers", "Show Callers", ["shift+alt+h"];
    ShowCalls, "go.calls", "Show Calls", [];
    ShowSupertypes, "go.supertypes", "Show Supertypes", [];
    ShowSubtypes, "go.subtypes", "Show Subtypes", [];
    GoBack, "go.back", "Go Back", ["alt+left"];
    GoForward, "go.forward", "Go Forward", ["alt+right"];
    NextProblem, "go.next_problem", "Next Problem", ["f8"];
    RestartServers, "lsp.restart", "Restart Language Servers", [];
    ToggleComment, "edit.toggle_comment", "Toggle Comment", ["mod+/"];
    SelectNext, "select.next", "Select Next Match", ["mod+d"];
    SkipNext, "select.skip", "Skip This Match", [];
    SelectAllMatches, "select.all_matches", "Select All Matches", ["mod+shift+l", "mod+f2"];
    UndoSelection, "select.undo", "Undo Last Selection", ["mod+u"];
    AddCaretAbove, "select.caret_above", "Add Cursor Above", ["mod+alt+up"];
    AddCaretBelow, "select.caret_below", "Add Cursor Below", ["mod+alt+down"];
    CaretsAtLineEnds, "select.line_ends", "Add Cursors to Line Ends", ["shift+alt+i"];
    SelectLine, "select.line", "Select Line", ["mod+l"];
    GoToBracket, "go.bracket", "Go to Bracket", ["mod+shift+\\"];
    MoveLineUp, "line.move_up", "Move Line Up", ["alt+up"];
    MoveLineDown, "line.move_down", "Move Line Down", ["alt+down"];
    CopyLineUp, "line.copy_up", "Copy Line Up", ["shift+alt+up"];
    CopyLineDown, "line.copy_down", "Copy Line Down", ["shift+alt+down"];
    DeleteLine, "line.delete", "Delete Line", ["mod+shift+k"];
    InsertLineBelow, "line.insert_below", "Insert Line Below", ["mod+enter"];
    InsertLineAbove, "line.insert_above", "Insert Line Above", ["mod+shift+enter"];
    JoinLines, "line.join", "Join Lines", [];
    IndentLines, "line.indent", "Indent Lines", ["mod+]"];
    OutdentLines, "line.outdent", "Outdent Lines", ["mod+["];
    SortLines, "line.sort", "Sort Lines Ascending", [];
    SortLinesDown, "line.sort_descending", "Sort Lines Descending", [];
    RemoveDuplicateLines, "line.remove_duplicates", "Remove Duplicate Lines", [];
    TrimLineEnds, "line.trim", "Trim Spaces at Line Ends", [];
    Fold, "fold.fold", "Fold", ["mod+shift+["];
    Unfold, "fold.unfold", "Unfold", ["mod+shift+]"];
    ToggleFold, "fold.toggle", "Toggle Fold", [];
    FoldAll, "fold.all", "Fold All", [];
    UnfoldAll, "fold.unfold_all", "Unfold All", [];
    UpperCase, "text.upper", "Upper Case", [];
    LowerCase, "text.lower", "Lower Case", [];
    TitleCase, "text.title", "Title Case", [];
    ShowFiles, "view.files", "Show Files", ["mod+shift+e"];
    ShowGit, "view.git", "Show Git", ["mod+shift+g"];
    GitGraph, "git.graph", "Git Graph", [];
    Commit, "git.commit", "Commit", [];
    StageFile, "git.stage_file", "Stage File", [];
    UnstageFile, "git.unstage_file", "Unstage File", [];
    StageAll, "git.stage_all", "Stage All", [];
    UnstageAll, "git.unstage_all", "Unstage All", [];
    StageChange, "git.stage_change", "Stage Change at Cursor", [];
    DiscardChange, "git.discard_change", "Discard Change at Cursor", [];
    SwitchBranch, "git.switch", "Switch Branch", [];
    NewBranch, "git.new_branch", "New Branch", [];
    MergeBranch, "git.merge", "Merge Branch", [];
    RebaseOnto, "git.rebase", "Rebase onto Branch", [];
    EditCommits, "git.rebase_interactive", "Interactive Rebase", [];
    GoOn, "git.continue", "Continue After Conflicts", [];
    SkipCommit, "git.skip", "Skip This Commit", [];
    Abort, "git.abort", "Abort Merge or Rebase", [];
    Stash, "git.stash", "Stash Changes", [];
    ApplyStash, "git.stash_apply", "Apply Latest Stash", [];
    PopStash, "git.stash_pop", "Pop Latest Stash", [];
    CherryPick, "git.cherry_pick", "Cherry-Pick Commit", [];
    RevertCommit, "git.revert", "Revert Commit", [];
    RebaseHere, "git.rebase_here", "Rebase onto Commit", [];
    EditFromHere, "git.rebase_from", "Interactive Rebase from Here", [];
    BranchHere, "git.branch_here", "New Branch at Commit", [];
    CopyCommitId, "git.copy_id", "Copy Commit ID", [];
    NextConflict, "conflict.next", "Next Conflict", ["alt+f5"];
    PreviousConflict, "conflict.previous", "Previous Conflict", ["shift+alt+f5"];
    TakeCurrent, "conflict.current", "Take Current Version", [];
    TakeIncoming, "conflict.incoming", "Take Incoming Version", [];
    TakeBoth, "conflict.both", "Take Both Versions", [];
    ToggleVersions, "conflict.versions", "Toggle Versions Side by Side", [];
    GitFetch, "git.fetch", "Fetch", [];
    GitPull, "git.pull", "Pull", [];
    GitPush, "git.push", "Push", [];
    ForcePush, "git.force_push", "Force Push", [];
    OlderChange, "git.older", "Older Change", ["alt+pageup"];
    NewerChange, "git.newer", "Newer Change", ["alt+pagedown"];
    OpenChanges, "git.changes", "Open Changes", [];
    FileHistory, "git.history", "File History", [];
    ToggleLineAuthor, "git.line_author", "Toggle Line Author", [];
    OpenOnWeb, "git.web", "Open on the Web", [];
    CopyWebLink, "git.copy_link", "Copy Web Link", [];
    ToggleSidebar, "view.toggle_sidebar", "Toggle Sidebar", ["mod+b"];
    TrustFolder, "workspace.trust", "Trust This Folder", [];
    RefreshFiles, "workspace.refresh", "Refresh File Tree", [];
    Debug, "debug.start", "Start or Continue", ["f5"];
    RunHere, "run.run", "Run Test or Program Here", [];
    DebugHere, "run.debug", "Debug Test or Program Here", [];
    PauseProgram, "debug.pause", "Pause", ["f6"];
    StopDebugging, "debug.stop", "Stop", ["shift+f5"];
    RestartDebugging, "debug.restart", "Restart", ["mod+shift+f5"];
    StepOver, "debug.over", "Step Over", ["f10"];
    StepInto, "debug.into", "Step Into", ["f11"];
    StepOut, "debug.out", "Step Out", ["shift+f11"];
    ToggleBreakpoint, "debug.breakpoint", "Toggle Breakpoint", ["f9"];
    BreakpointCondition, "debug.condition", "Breakpoint Condition", ["shift+f9"];
    ShowBreakpoints, "debug.breakpoints", "Show Breakpoints", [];
    RemoveBreakpoints, "debug.remove_breakpoints", "Remove All Breakpoints", [];
    ToggleDebugPanel, "debug.panel", "Toggle Debug Panel", ["mod+shift+d"];
    ChooseTheme, "view.theme", "Choose Theme", [];
    ChooseLanguage, "file.language", "Choose Language", [];
    ChooseFont, "view.font", "Choose Font", [];
    ChooseTerminalFont, "terminal.font", "Choose Terminal Font", [];
    AlignColumns, "csv.align", "Align CSV Columns", [];
    ShrinkColumns, "csv.shrink", "Shrink CSV Columns", [];
    SwitchAppearance, "view.appearance", "Switch Light and Dark", [];
    ToggleMinimap, "view.toggle_minimap", "Toggle Minimap", [];
    ToggleWrap, "view.toggle_wrap", "Toggle Line Wrap", ["alt+z"];
    TogglePreview, "view.toggle_preview", "Toggle Preview", ["mod+shift+v"];
    UndoAgent, "agent.undo", "Undo Agent's Last Change", [];
    RedoAgent, "agent.redo", "Redo Agent's Last Change", [];
    FollowAgent, "agent.follow", "Follow Agent", [];
    ClearHighlights, "agent.clear_highlights", "Clear Agent's Highlights", [];
    CreateRoom, "room.create", "Create Room", [];
    JoinRoom, "room.join", "Join Room", [];
    ToggleRoom, "room.toggle", "Toggle Room Panel", [];
    CopyInvitation, "room.copy_invitation", "Copy Invitation", [];
    SaveCopy, "room.save_copy", "Save a Copy of the Room", [];
    LeaveRoom, "room.leave", "Leave or Close Room", [];
    ToggleTerminal, "terminal.toggle", "Toggle Terminal", ["ctrl+`", "mod+j"];
    NewTerminal, "terminal.new", "New Terminal", ["ctrl+shift+`"];
    MaximizeTerminal, "terminal.maximize", "Maximize or Restore Terminal", [];
    CloseTerminal, "terminal.close", "Close Terminal", [];
    ZoomIn, "view.zoom_in", "Zoom In", ["mod+=", "mod+plus"];
    ZoomOut, "view.zoom_out", "Zoom Out", ["mod+-"];
    ResetZoom, "view.reset_zoom", "Reset Zoom", ["mod+0"];
    OpenSettings, "app.settings", "Settings", ["mod+,"];
    OpenShortcuts, "app.shortcuts", "Keyboard Shortcuts", [];
    About, "app.about", "About kod", [];
    CheckUpdates, "app.check_updates", "Check for Updates", [];
    Update, "app.update", "Install Update", [];
    OpenSettingsFile, "app.settings_file", "Open Settings File", [];
    Quit, "app.quit", "Exit", [];
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn ids_and_shortcuts_are_unique() {
        let ids: HashSet<_> = Command::ALL.iter().map(|c| c.id()).collect();
        assert_eq!(ids.len(), Command::ALL.len());
        let keys: Vec<_> = Command::ALL.iter().flat_map(|c| c.keys()).collect();
        assert_eq!(keys.iter().collect::<HashSet<_>>().len(), keys.len());
    }
}

use super::*;

#[derive(Default)]
struct Page {
    text: String,
    selections: Vec<Selection>,
    undo: Vec<(String, Vec<Selection>)>,
    clipboard: String,
    ran: Vec<Command>,
    asked: Vec<Ask>,
}

impl Host for Page {
    fn text(&self) -> &str {
        &self.text
    }
    fn selections(&self) -> Vec<Selection> {
        self.selections.clone()
    }
    fn select(&mut self, selections: &[Selection]) {
        self.selections = selections.to_vec();
    }
    fn change(&mut self, change: Change) {
        self.undo.push((self.text.clone(), self.selections.clone()));
        for (range, text) in change.edits.into_iter().rev() {
            self.text.replace_range(range, &text);
        }
        self.selections = change.selections;
    }
    fn undo(&mut self) {
        if let Some((text, selections)) = self.undo.pop() {
            self.text = text;
            self.selections = selections;
        }
    }
    fn redo(&mut self) {}
    fn run(&mut self, command: Command) {
        let (text, all) = (&self.text, &self.selections);
        let change = match command {
            Command::JoinLines => crate::lines::join_lines(text, all),
            Command::IndentLines => crate::lines::indent_lines(text, all, "  ", true),
            Command::InsertLineAbove => crate::lines::insert_line_above(text, all),
            Command::InsertLineBelow => {
                let ends = crate::lines::carets_at_ends(text, all);
                super::change(
                    ends.iter()
                        .map(|end| Edit {
                            range: end.focus..end.focus,
                            text: "\n".into(),
                            select: 1..1,
                        })
                        .collect(),
                )
            }
            _ => return self.ran.push(command),
        };
        self.change(change);
    }
    fn copy(&mut self, text: String) {
        self.clipboard = text;
    }
    fn page(&self) -> usize {
        4
    }
    fn ask(&mut self, ask: Ask) {
        self.asked.push(ask);
    }
}

fn keys(typed: &str) -> Vec<Key> {
    let mut keys = Vec::new();
    let mut rest = typed;
    while let Some(char) = rest.chars().next() {
        let named = rest.strip_prefix('<').and_then(|rest| rest.split_once('>'));
        let key = named.and_then(|(name, after)| {
            let key = match name.split_once('-') {
                Some(("C", key)) => Key::Ctrl(key.chars().next()?),
                Some(("A", key)) => Key::Alt(key.chars().next()?),
                _ if name == "esc" => Key::Escape,
                _ if name == "cr" => Key::Enter,
                _ => return None,
            };
            Some((key, after))
        });
        match key {
            Some((key, after)) => {
                keys.push(key);
                rest = after;
            }
            None => {
                keys.push(Key::Char(char));
                rest = &rest[char.len_utf8()..];
            }
        }
    }
    keys
}

/// Runs keys on a text, where `|` is the cursor, and gives the text with the cursors marked.
fn run_with(modal: &mut Modal, page: &mut Page, typed: &str) {
    for key in keys(typed) {
        if !modal.key(key, page) && modal.types() {
            let text = match key {
                Key::Char(char) => char.to_string(),
                Key::Enter => "\n".into(),
                _ => continue,
            };
            Modal::insert(&text, page);
        }
    }
}

fn page(text: &str) -> Page {
    let at = text.find('|').unwrap_or(0);
    Page {
        text: text.replacen('|', "", 1),
        selections: vec![Selection::caret(at)],
        ..Page::default()
    }
}

fn run(style: Style, text: &str, typed: &str) -> (Modal, Page) {
    let mut modal = Modal::default();
    modal.set_style(style);
    let mut page = page(text);
    run_with(&mut modal, &mut page, typed);
    (modal, page)
}

fn vim(text: &str, typed: &str) -> String {
    let (modal, page) = run(Style::Vim, text, typed);
    let mut cursors = modal.cursors(&page.text, &page.selections);
    cursors.sort_unstable();
    let mut out = page.text;
    for at in cursors.into_iter().rev() {
        out.insert(at, '|');
    }
    out
}

/// Selections are in `[]`.
fn helix(text: &str, typed: &str) -> String {
    let (_, page) = run(Style::Helix, text, typed);
    let mut ranges: Vec<_> = page.selections.iter().map(|s| s.range()).collect();
    ranges.sort_by_key(|range| range.start);
    let mut out = page.text;
    for range in ranges.into_iter().rev() {
        out.insert(range.end, ']');
        out.insert(range.start, '[');
    }
    out
}

fn check(run: fn(&str, &str) -> String, cases: &[(&str, &str, &str)]) {
    for (text, typed, expected) in cases {
        assert_eq!(run(text, typed), *expected, "{typed} on {text:?}");
    }
}

#[test]
fn vim_moves() {
    check(
        vim,
        &[
            ("|one two.x", "w", "one |two.x"),
            ("|one two.x", "ww", "one two|.x"),
            ("|one two.x", "2W", "one two.|x"),
            ("|one two", "e", "on|e two"),
            ("one tw|o", "b", "one |two"),
            ("one tw|o", "bb", "|one two"),
            ("one tw|o", "ge", "on|e two"),
            ("|abc", "$", "ab|c"),
            ("|abc", "9l", "ab|c"),
            ("  a|b", "0", "|  ab"),
            ("  a|b", "^", "  |ab"),
            ("abc|d\nx\nabcd", "jj", "abcd\nx\nabc|d"),
            ("|abcd\nx\nabcdef", "$jj", "abcd\nx\nabcde|f"),
            ("|a\nb\nc", "G", "a\nb\n|c"),
            ("a\nb\n|c", "gg", "|a\nb\nc"),
            ("|a\nb\nc", "2G", "a\n|b\nc"),
            ("|a.b.c", "f.;", "a.b|.c"),
            ("|a.b.c", "2t.", "a.|b.c"),
            ("|a.b.c", "t.;", "a.|b.c"),
            ("a.b.|c", "F.;,", "a.b|.c"),
            ("|f(a(b)c)", "%", "f(a(b)c|)"),
            ("a\n|b\n\nc", "}", "a\nb\n|\nc"),
            ("|1\n2\n3\n4\n5", "<C-d>", "1\n2\n|3\n4\n5"),
        ],
    );
}

#[test]
fn vim_changes() {
    check(
        vim,
        &[
            ("|one two", "dw", "|two"),
            ("one |two\nx", "dw", "one| \nx"),
            ("|one two three", "d2w", "|three"),
            ("|one two three", "2dw", "|three"),
            ("|one two", "cwx<esc>", "|x two"),
            ("|a b", "cwx<esc>", "|x b"),
            ("a|b", "D", "|a"),
            ("ab|c", "x", "a|b"),
            ("|abc", "2x", "|c"),
            ("a|bc", "X", "|bc"),
            ("a\n  |b\nc", "dd", "a\n|c"),
            ("a\n|b", "dd", "|a"),
            ("|a\nb\nc", "dj", "|c"),
            ("a\n|b\nc", "2dd", "|a"),
            ("|a\nb", "ddp", "b\n|a"),
            ("|a\nb", "yyjp", "a\nb\n|a"),
            ("|a\nb", "yyP", "|a\na\nb"),
            ("|ab", "xp", "b|a"),
            ("|ab cd", "yw$p", "ab cdab| "),
            ("  |a", "ccx<esc>", "  |x"),
            ("|a b", "Cx<esc>", "|x"),
            ("|abc", "rx", "|xbc"),
            ("|abc", "3rx", "xx|x"),
            ("|abc", "~", "A|bc"),
            ("|a\nb", "J", "a| b"),
            ("|a\nb", ">>", "  |a\nb"),
            ("|ab cd", "gUiw", "|AB cd"),
            ("x |7", "3<C-a>", "x 1|0"),
            ("|x-1", "2<C-x>", "x-|3"),
            ("a|bc", "ix<esc>", "a|xbc"),
            ("a|b", "ax<esc>", "ab|x"),
            ("|ab", "3ix<esc>", "xx|xab"),
            ("|a", "ob<esc>", "a\n|b"),
            ("|a", "Ob<esc>", "|b\na"),
            ("|ab", "xu", "|ab"),
            ("|abcd", "x..", "|d"),
            ("|a b c", "cwx<esc>w.", "x |x c"),
            ("|a\nb", "Ax<esc>j.", "ax\nb|x"),
            ("|a b", "\"ayw\"_dw\"aP", "a| b"),
            ("|a b", "ywdd\"0P", "a| "),
        ],
    );
}

#[test]
fn vim_objects() {
    check(
        vim,
        &[
            ("one t|wo x", "diw", "one | x"),
            ("one t|wo x", "daw", "one |x"),
            ("one t|wo", "daw", "on|e"),
            ("f(a, |b)", "ci(x<esc>", "f(|x)"),
            ("f(a, |b)", "da(", "|f"),
            ("x = \"a |b\"", "di\"", "x = \"|\""),
            ("f {\n  |a\n  b\n}", "di{", "f {\n|}"),
            ("<p>a <b>|x</b></p>", "dit", "<p>a <b>|</b></p>"),
            ("a\n|b\nc\n\nd", "dap", "|d"),
        ],
    );
}

#[test]
fn vim_selects() {
    check(
        vim,
        &[
            ("|abcd", "vld", "|cd"),
            ("ab|cd", "vhd", "a|d"),
            ("|a\nb\nc", "Vjd", "|c"),
            ("a|b\ncd\nef", "<C-v>jd", "|a\nc\nef"),
            ("|ab\ncd", "<C-v>jIx<esc>", "|xab\n|xcd"),
            ("|ab cd", "yiwwviwp", "ab a|b"),
            ("|abcd", "vlU", "|ABcd"),
            ("a |b c", "viwd", "a | c"),
            ("|abcdef", "vld.", "|ef"),
            ("|abc", "vly$p", "abca|b"),
            ("|a\nb", "vjojd", "a\n|"),
        ],
    );
}

#[test]
fn vim_asks_and_waits() {
    let (modal, page) = run(Style::Vim, "|one two", "wv:");
    assert_eq!(page.asked, [Ask::Command { selected: true }]);
    assert_eq!(modal.status().unwrap().0, "VISUAL");
    let (_, page) = run(Style::Vim, "|one two", "*3nZZgd");
    let word = Ask::Word {
        text: "one".into(),
        backward: false,
    };
    let next = Ask::Next {
        backward: false,
        count: 3,
    };
    assert_eq!(page.asked, [word, next, Ask::SaveAndClose]);
    assert_eq!(page.ran, [Command::GoToDefinition]);
    let (mut modal, mut page) = run(Style::Vim, "|one", "2d");
    assert_eq!(modal.status().unwrap(), ("NORMAL", "2d".into()));
    assert!(modal.key(Key::Escape, &mut page));
    assert!(!modal.key(Key::Escape, &mut page));
    assert!(!modal.key(Key::Ctrl('s'), &mut page), "others handle it");
    // What another program copied.
    assert!(modal.pastes(Key::Char('p')));
    modal.set_clipboard("new");
    modal.key(Key::Char('P'), &mut page);
    assert_eq!(page.text, "newone");
    // The mouse selects.
    page.selections = vec![Selection {
        anchor: 0,
        focus: 3,
    }];
    modal.key(Key::Char('d'), &mut page);
    assert_eq!(
        (page.text.as_str(), page.clipboard.as_str()),
        ("one", "new")
    );
}

#[test]
fn helix_selects() {
    check(
        helix,
        &[
            ("|one two", "w", "[one ]two"),
            ("|one two", "ww", "one [two]"),
            ("|one two", "e", "[one] two"),
            ("|one two", "ee", "one[ two]"),
            ("one tw|o", "b", "one [two]"),
            ("one |two", "b", "[one ]two"),
            ("|one two", "vww", "[one two]"),
            ("|a b,c", "f,", "[a b,]c"),
            ("|a b,c", "t,", "[a b],c"),
            ("a\n|b\nc", "x", "a\n[b\n]c"),
            ("|a\nb\nc", "xx", "[a\nb\n]c"),
            ("|one two", "w;", "one[ ]two"),
            ("|ab\ncd", "C", "[a]b\n[c]d"),
            ("|ab\ncd", "C,", "ab\n[c]d"),
            ("a\nb|", "%", "[a\nb]"),
            ("a\nb", "%<A-s>", "[a]\n[b]"),
            ("f(a|b)", "mi(", "f([ab])"),
            ("f(a|b)", "ma(", "f[(ab)]"),
            ("|(ab)", "mm", "(ab[)]"),
            ("|a\nb\nc", "ge", "a\nb\n[c]"),
            ("|abc", "gl", "ab[c]"),
        ],
    );
}

#[test]
fn helix_changes() {
    check(
        helix,
        &[
            ("|one two", "wd", "[t]wo"),
            ("|one two", "wcx<esc>", "x[t]wo"),
            ("|a\nb", "xd", "[b]"),
            ("|a\nb", "xyp", "a\n[a\n]b"),
            ("|a\nb", "xyjp", "a\nb\n[a]"),
            ("|ab", "yp", "a[a]b"),
            ("|ab", "ix<esc>", "x[a]b"),
            ("|ab", "ax<esc>", "a[x]b"),
            ("|ab cd", "e~", "[AB] cd"),
            ("|ab cd", "erx", "[xx] cd"),
            ("|ab", "ems(", "[(ab)]"),
            ("(a|b)", "mr([", "[[ab]]"),
            ("(a|b)", "md(", "[ab]"),
            ("|a b", "cx<esc>l.", "x x[]"),
            ("|ab\ncd", "Cd", "[b]\n[d]"),
            ("|ab", "du", "[a]b"),
            ("  |a\nb", "xcx<esc>", "  x[\n]b"),
        ],
    );
    let (mut modal, mut page) = run(Style::Helix, "|a1b2", "%s");
    assert_eq!(page.asked, [Ask::Pattern { split: false }]);
    modal.select_matches(&[1..2, 3..4], false, &mut page);
    run_with(&mut modal, &mut page, "d");
    assert_eq!(page.text, "ab");
}

#[test]
fn counts_up_and_down() {
    let add = |text, by| add_to_number(text, 0, by).map(|(_, new)| new);
    assert_eq!(add("x 009", 1).unwrap(), "010");
    assert_eq!(add("-1", 1).unwrap(), "0");
    assert_eq!(add("0", -1).unwrap(), "-1");
    assert_eq!(add("x", 1), None);
}

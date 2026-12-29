//! Files with columns, such as CSV: a color for each column, and a table next to the text.

use std::borrow::Cow;
use std::rc::Rc;

use kod_core::command::Command;
use kod_core::csv::{self, Row};
use kod_lsp::Severity;
use rune::{Color, El, Span, Tx, text};
use rune_kit::syntax::{Highlight, Syntax, SyntaxTheme};
use rune_kit::{Cell, Kit, Table, TableColumn};
use serde_json::Value;

use crate::app::{App, Doc, DocId};
use crate::lsp::{Mark, Origin};

/// Larger files are only text.
const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_PROBLEMS: usize = 200;
/// So many rows decide how wide the columns of the table are.
const MEASURED_ROWS: usize = 200;
const MAX_WIDTH: f32 = 360.0;
/// What one cell of the table shows at most.
const MAX_CELL_CHARS: usize = 300;
/// The column of the table with the numbers of the lines.
const LINE: &str = "line";

/// The columns of a text, up to date after [`App::sync_columns`].
#[derive(Clone)]
pub struct Columns {
    revision: u64,
    pub separator: char,
    pub rows: Rc<Vec<Row>>,
    /// How wide the columns of the table are, in characters.
    widths: Vec<usize>,
}

impl Columns {
    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn read(text: &str, candidates: &str, revision: u64) -> Option<Self> {
        let separator = csv::separator(text, candidates)?;
        let rows = csv::rows(text, separator);
        let mut widths = Vec::new();
        for row in rows.iter().take(MEASURED_ROWS) {
            widths.resize(widths.len().max(row.len()), 0);
            for (field, widest) in row.iter().zip(&mut widths) {
                *widest = (*widest).max(text[field.clone()].chars().count());
            }
        }
        Some(Self {
            revision,
            separator,
            rows: Rc::new(rows),
            widths,
        })
    }

    /// The number of the column at a byte, from 1, and its name in the first row.
    pub fn name_at(&self, text: &str, byte: usize) -> Option<(usize, String)> {
        let (_, column) = csv::place(&self.rows, byte)?;
        let field = self.rows.first()?.get(column);
        let name = field.map_or(String::new(), |field| csv::value(&text[field.clone()]));
        Some((column + 1, name))
    }

    /// Marks the rows that have not as many columns as the first.
    fn problems(&self) -> Vec<Mark> {
        let expected = self.rows.first().map_or(0, Vec::len);
        let odd = self.rows.iter().filter(|row| row.len() != expected);
        let marks = odd.take(MAX_PROBLEMS).filter_map(|row| {
            let count = row.len();
            Some(Mark {
                origin: Origin::Columns,
                range: row.first()?.start..row.last()?.end,
                severity: Severity::Warning,
                message: format!("Columns: {count} here, {expected} in the first row"),
                raw: Value::Null,
            })
        });
        marks.collect()
    }
}

/// The colors of the columns, in turn. Themes use some for several things.
fn colors(theme: &SyntaxTheme) -> Vec<Syntax> {
    let kinds = [
        Syntax::Function,
        Syntax::String,
        Syntax::Keyword,
        Syntax::Number,
        Syntax::Type,
        Syntax::Property,
        Syntax::Attribute,
        Syntax::Regex,
        Syntax::Operator,
        Syntax::Parameter,
    ];
    let mut seen: Vec<Color> = Vec::new();
    let new = kinds.into_iter().filter(|kind| {
        let color = theme.color(*kind);
        let is_new = !seen.contains(&color);
        seen.push(color);
        is_new
    });
    new.collect()
}

/// Colors a part of a text that starts with a row.
pub fn highlight(text: &str, separator: char, theme: &SyntaxTheme) -> Vec<Highlight> {
    let colors = colors(theme);
    let rows = csv::rows(text, separator).into_iter();
    let fields = rows.flat_map(|row| row.into_iter().enumerate());
    let shown = fields.filter(|(_, field)| !field.is_empty());
    shown
        .map(|(column, field)| (field, colors[column % colors.len()].into()))
        .collect()
}

pub fn spans(text: &str, separator: char, theme: &SyntaxTheme) -> Vec<Span> {
    let all = highlight(text, separator, theme).into_iter();
    all.map(|(range, paint)| Span::new(range.start, range.end).color(theme.paint(paint)))
        .collect()
}

impl App {
    /// Finds the columns of the active document again when it has changed.
    pub fn sync_columns(&mut self) -> bool {
        let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) else {
            return false;
        };
        let revision = doc.edit.content_revision();
        let candidates = doc.language.as_ref().and_then(|l| l.columns.as_ref());
        let candidates = candidates.filter(|_| doc.edit.text.len() <= MAX_BYTES);
        let known = doc.columns.as_ref().map(|columns| columns.revision);
        if candidates.is_none() && known.is_none() || known == Some(revision) {
            return false;
        }
        let read = |candidates: &String| Columns::read(&doc.edit.text, candidates, revision);
        doc.columns = candidates.and_then(read);
        doc.marks.retain(|mark| mark.origin != Origin::Columns);
        if let Some(columns) = &doc.columns {
            doc.marks.extend(columns.problems());
            doc.marks
                .sort_by_key(|mark| (mark.range.start, mark.severity));
        }
        true
    }

    pub fn change_columns(&mut self, command: Command, tx: &mut Tx) {
        self.sync_columns();
        let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) else {
            return;
        };
        let Some(columns) = &doc.columns else {
            self.notice = Some("This file has no columns, or it is too large".into());
            return;
        };
        let (old, rows) = (&doc.edit.text, &columns.rows);
        let new = match command {
            Command::AlignColumns => csv::align(old, rows),
            _ => csv::shrink(old, rows),
        };
        if new == *old {
            return;
        }
        let place = csv::place(rows, doc.edit.focus);
        doc.set_text(&new, 0);
        // The caret stays in its field.
        self.sync_columns();
        let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) else {
            return;
        };
        let field = place.and_then(|(row, column)| {
            let columns = doc.columns.as_ref()?;
            Some(columns.rows.get(row)?.get(column)?.start)
        });
        doc.show_long_lines();
        doc.edit.set_caret(field.unwrap_or(0));
        doc.hide_long_lines();
        self.focus_editor(tx);
        self.reveal_caret(tx);
    }

    /// Shows the row of the table in the text.
    fn go_to_row(&mut self, id: DocId, row: &str, tx: &mut Tx) {
        let Some(doc) = self.doc_mut(id) else { return };
        let start = row.parse().ok().and_then(|row: usize| {
            let row = doc.columns.as_ref()?.rows.get(row)?;
            Some(row.first()?.start)
        });
        if let Some(start) = start {
            doc.show_long_lines();
            doc.edit.clear_extra_carets();
            doc.edit.set_caret(start);
            doc.hide_long_lines();
            self.reveal_caret(tx);
        }
    }
}

/// The columns, if they are those of the text as it is now.
fn current(doc: &Doc) -> Option<&Columns> {
    let columns = doc.columns.as_ref()?;
    (columns.revision == doc.edit.content_revision()).then_some(columns)
}

fn cell(doc: &Doc, row: usize, column: &str) -> Option<String> {
    let columns = current(doc)?;
    let row = columns.rows.get(row)?;
    if column == LINE {
        return Some((doc.edit.line_of_byte(row.first()?.start) + 1).to_string());
    }
    let field = row.get(column.parse::<usize>().ok()?)?;
    let value = csv::value(&doc.edit.text[field.clone()]);
    let value = value.replace(['\n', '\r'], " ");
    Some(value.chars().take(MAX_CELL_CHARS).collect())
}

/// The rows of `doc` after the first one, under the names from that one. `preview` shows them.
pub fn table(app: &App, preview: &Doc, doc: &Doc, theme: &SyntaxTheme, k: &Kit) -> El {
    let (id, view) = (doc.id, preview.view);
    let Some(columns) = current(doc).filter(|columns| !columns.rows.is_empty()) else {
        let none = text("Nothing to show as a table").font(k.ty.body);
        return none.color(k.c.text_faint).padding(16.0);
    };
    let colors: Vec<_> = colors(theme)
        .iter()
        .map(|kind| theme.color(*kind))
        .collect();
    let faint = k.c.text_faint;
    let font = k.ty.small;
    let char_width = rune::text::advance("0", font);
    let mut table = Table::new_opt(
        move |app: &App| app.by_view(view).map(|doc| &doc.preview.table),
        move |app: &mut App| app.by_view_mut(view).map(|doc| &mut doc.preview.table),
        move |app: &App| {
            let columns = app.doc(id).and_then(current);
            columns.map_or(0, |columns| columns.rows.len().saturating_sub(1))
        },
        |_, row| Cow::Owned((row + 1).to_string()),
    )
    .key(format!("table-{view}"))
    .name("Table")
    .scroll_wide(true)
    .virtual_columns(true)
    .resize_mode(rune_kit::ColumnResizeMode::Single)
    .scroll_bar(true)
    .column(TableColumn::new(LINE, "#").label("Line").width(56.0));
    for (index, width) in columns.widths.iter().enumerate() {
        let name = cell(doc, 0, &index.to_string()).unwrap_or_default();
        let width = (*width as f32 * char_width + 28.0).clamp(64.0, MAX_WIDTH);
        table = table.column(TableColumn::new(index.to_string(), name).width(width));
    }
    table
        .cell(move |app: &App, row, column| {
            let shown = app.doc(id).and_then(|doc| cell(doc, row + 1, column));
            let color = match column.parse::<usize>() {
                Ok(column) => colors[column % colors.len()],
                Err(_) => faint,
            };
            let shown = shown.unwrap_or_default();
            let label = shown.clone();
            Cell::el(text(shown).font(font).color(color).truncate()).label(label)
        })
        .on_select(move |app: &mut App, row, tx| {
            app.activate(id);
            app.go_to_row(id, row, tx);
        })
        .build(app, k)
        .grow(1.0)
        .min_h(0.0)
}

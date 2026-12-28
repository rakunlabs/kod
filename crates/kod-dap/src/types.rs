//! The parts of the protocol the editor uses.

use serde_json::{Value, json};

/// What a debugger can do.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Capabilities {
    /// Waits for `configurationDone` before the program runs.
    pub configuration_done: bool,
    /// Can evaluate what the pointer is on.
    pub hover: bool,
    pub conditions: bool,
    pub paging: bool,
    /// The kinds of exceptions that it stops at by default. `None` if it has none to choose.
    pub exceptions: Option<Vec<String>>,
}

impl Capabilities {
    pub fn parse(body: &Value) -> Self {
        let can = |name: &str| body[name] == true;
        let filters = body["exceptionBreakpointFilters"].as_array();
        Self {
            configuration_done: can("supportsConfigurationDoneRequest"),
            hover: can("supportsEvaluateForHovers"),
            conditions: can("supportsConditionalBreakpoints"),
            paging: can("supportsVariablePaging"),
            exceptions: filters.map(|filters| {
                let on = filters.iter().filter(|filter| filter["default"] == true);
                on.filter_map(|filter| text(&filter["filter"])).collect()
            }),
        }
    }

    /// What the editor tells a debugger about itself.
    pub fn of_editor() -> Value {
        json!({
            "clientID": "kod",
            "clientName": "kod",
            "adapterID": "kod",
            "locale": "en",
            "linesStartAt1": true,
            "columnsStartAt1": true,
            "pathFormat": "path",
            "supportsVariableType": true,
            "supportsVariablePaging": true,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thread {
    pub id: i64,
    pub name: String,
}

/// A call that has not returned yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub id: i64,
    pub name: String,
    /// The file as the debugger names it, and the line from 0.
    pub place: Option<(String, usize)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    pub name: String,
    /// What to ask [`variables`] for.
    pub reference: i64,
    /// Takes long to read, or is rarely of interest.
    pub expensive: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variable {
    pub name: String,
    pub value: String,
    pub kind: String,
    /// What to ask for its parts, or 0 when it has none.
    pub reference: i64,
    /// How many elements it has, if it is a list.
    pub elements: u64,
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn list<T>(items: &Value, read: impl Fn(&Value) -> Option<T>) -> Vec<T> {
    let items = items.as_array().into_iter().flatten();
    items.filter_map(read).collect()
}

pub fn threads(body: &Value) -> Vec<Thread> {
    list(&body["threads"], |thread| {
        Some(Thread {
            id: thread["id"].as_i64()?,
            name: text(&thread["name"]).unwrap_or_default(),
        })
    })
}

pub fn frames(body: &Value) -> Vec<Frame> {
    list(&body["stackFrames"], |frame| {
        let source = &frame["source"];
        // A source with a reference is not a file.
        let is_file = source["sourceReference"].as_i64().unwrap_or(0) == 0;
        let path = text(&source["path"]).filter(|path| is_file && !path.is_empty());
        let line = frame["line"].as_u64().unwrap_or(0) as usize;
        Some(Frame {
            id: frame["id"].as_i64()?,
            name: text(&frame["name"]).unwrap_or_default(),
            place: path.zip(line.checked_sub(1)),
        })
    })
}

pub fn scopes(body: &Value) -> Vec<Scope> {
    list(&body["scopes"], |scope| {
        Some(Scope {
            name: text(&scope["name"])?,
            reference: scope["variablesReference"].as_i64()?,
            expensive: scope["expensive"] == true || scope["presentationHint"] == "registers",
        })
    })
}

pub fn variables(body: &Value) -> Vec<Variable> {
    list(&body["variables"], |variable| {
        Some(Variable {
            name: text(&variable["name"])?,
            value: text(&variable["value"]).unwrap_or_default(),
            kind: text(&variable["type"]).unwrap_or_default(),
            reference: variable["variablesReference"].as_i64().unwrap_or(0),
            elements: variable["indexedVariables"].as_u64().unwrap_or(0),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_a_debugger_can_do() {
        let of = |body: Value| Capabilities::parse(&body);
        assert_eq!(of(json!({})), Capabilities::default());
        let filters = json!([{ "filter": "a", "default": true }, { "filter": "b" }]);
        let can = of(json!({
            "supportsEvaluateForHovers": true,
            "exceptionBreakpointFilters": filters,
        }));
        assert!(can.hover && !can.conditions);
        assert_eq!(can.exceptions, Some(vec!["a".to_owned()]));
    }

    #[test]
    fn reads_frames_with_and_without_a_file() {
        let found = frames(&json!({ "stackFrames": [
            { "id": 1, "name": "f", "line": 4, "source": { "path": "/a.go" } },
            { "id": 2, "name": "g", "line": 0, "source": { "path": "/a.go" } },
            { "id": 3, "name": "h", "line": 4, "source": { "path": "x", "sourceReference": 9 } },
            { "id": 4, "name": "i", "line": 4 },
        ]}));
        let places: Vec<_> = found.into_iter().map(|frame| frame.place).collect();
        assert_eq!(places, [Some(("/a.go".into(), 3)), None, None, None]);
    }
}

//! ADR 0067's native-value Frictionless profile, rendered from the shared descriptor.
use std::collections::BTreeMap;

use crate::{descriptor::heading, ColumnType, Described, Layout, Level, OpenKind, Reach, Table};
use serde_json::{json, Value};

impl Table {
    /// Declares the table's rows to be subjects whose canonical address is in the column `field`
    /// (#4199): all of `kind`, or with no kind, each of its address's last segment's. The column
    /// must be declared, and hold addresses.
    pub fn declare_subject(&mut self, kind: Option<OpenKind<'static>>, field: &str) {
        let column = self.key.iter().chain(&self.columns).find(|column| column.name == field);
        assert!(column.is_some_and(|column| column.address), "a subject field `{field}` is a declared address column");
        self.subject = Some(crate::Subject { kind, field: field.to_owned() });
    }
    /// Expand references into their complete natural target key, never a store-local id.
    pub fn with_natural_references(&self) -> Table {
        let mut table = self.clone();
        let existing: std::collections::BTreeSet<_> = self.key.iter().chain(&self.columns).map(|column| column.name.clone()).collect();
        let expand = |columns: &[crate::ColumnDef]| -> Vec<crate::ColumnDef> {
            columns
                .iter()
                .flat_map(|column| {
                    let mut fields = Vec::new();
                    if let Some(target) = &column.reference {
                        let suffixes = if target == "resource_identity" { vec!["kind", "home"] } else { vec!["home"] };
                        for suffix in suffixes {
                            let name = format!("{}.{}", column.name, suffix);
                            if !existing.contains(&name) {
                                let mut field = crate::ColumnDef::new(name, ColumnType::Text, column.nullable);
                                field.add_role("identity");
                                if self.key.iter().any(|key| key.name == column.name) {
                                    field.add_role("key");
                                }
                                fields.push(field);
                            }
                        }
                    }
                    fields.push(column.clone());
                    fields
                })
                .collect()
        };
        let own = self.key.len() - self.own_key;
        let inherited = expand(&self.key[..own]).len();
        table.key = expand(&self.key);
        table.own_key = table.key.len() - inherited;
        table.columns = expand(&self.columns);
        table
    }
    /// The table with the fields its [`Described::NamedByAddress`], [`Described::Joined`] and
    /// [`Described::Computed`] marks add to a read, after its own columns; none of them is stored
    /// in it. An enum column has the value a [`Described::Started`] mark adds to it.
    pub fn with_read_fields(&self) -> Table {
        let mut table = self.clone();
        for mark in &self.described {
            let names = match *mark {
                Described::NamedByAddress { column } => {
                    let mut address = crate::ColumnDef::new(column, ColumnType::Text, false);
                    address.address = true;
                    table.columns.push(address);
                    continue;
                }
                Described::Joined { columns, .. } => columns.iter().map(|(field, _)| *field).collect(),
                Described::Computed { column, .. } => vec![column],
                Described::Started { source, named, .. } => {
                    let column = table.columns.iter_mut().find(|column| column.name == source).expect("a started row's source column");
                    column.categories.push((named.to_owned(), named.to_owned()));
                    continue;
                }
                _ => continue,
            };
            table.columns.extend(names.into_iter().map(|name| crate::ColumnDef::new(name, ColumnType::Text, true)));
        }
        table
    }
    /// The table as the rows wire carries it: every enum column holds its readable names (the
    /// Rust variant names, `Landed`), in code order, in place of its stored codes. Short codes
    /// stay in storage and SQL; a stored kind's reads name them through this view (ADR 0047: the
    /// change is wire only). A column without names keeps its values.
    pub fn readable(&self) -> Table {
        let mut table = self.clone();
        for column in table.key.iter_mut().chain(&mut table.columns) {
            if matches!(column.ty, ColumnType::Code(_)) && !column.categories.is_empty() {
                let names: Vec<String> = column.categories.iter().map(|(_, name)| name.clone()).collect();
                column.categories = names.iter().map(|name| (name.clone(), name.clone())).collect();
                column.ty = ColumnType::Code(names);
            }
        }
        table
    }
    /// Frictionless Table Schema v2 without text parsing conventions. Native values cross
    /// the wire; interned text and references never expose backend-local identifiers.
    pub fn frictionless(&self) -> Value {
        let expanded = self.with_natural_references();
        let this = &expanded;
        let fields: Vec<_> = this
            .key
            .iter()
            .chain(&this.columns)
            .map(|column| {
                let ty = match column.ty {
                    _ if column.address => "address",
                    ColumnType::Integer => "integer",
                    ColumnType::Number => "number",
                    ColumnType::Bool => "boolean",
                    ColumnType::Timestamp => "datetime",
                    ColumnType::Frozen | ColumnType::Cbor => "object",
                    _ => "string",
                };
                let mut field = json!({"name":column.name,"type":ty,"constraints":{"required":!column.nullable}});
                if column.ty == ColumnType::Blob {
                    field["format"] = json!("binary");
                }
                if let ColumnType::Code(values) = &column.ty {
                    field["constraints"]["enum"] = json!(values);
                }
                if !column.levels.is_empty() {
                    field["categories"] = column.categories.iter().map(|(value, name)| category(value, name, &column.levels)).collect();
                }
                field.as_object_mut().expect("field object").extend(column.properties.clone());
                if field.get("title").is_none() {
                    field["title"] = json!(heading(&column.name));
                }
                for mark in &this.described {
                    match *mark {
                        Described::Heading { column: name, title } if name == column.name => field["title"] = json!(title),
                        Described::Role { column: name, role } if name == column.name => match field["roles"].as_array_mut() {
                            Some(roles) => roles.push(json!(role)),
                            None => field["roles"] = json!([role]),
                        },
                        _ => {}
                    }
                }
                field
            })
            .collect();
        let foreign_keys: Vec<_> = this
            .key
            .iter()
            .chain(&this.columns)
            .filter_map(|column| {
                // A parent mark names its key itself, so a column read from a document, which
                // stores no reference, still reaches its parent's table.
                let parent = this.described.iter().find_map(|mark| match *mark {
                    Described::Parent { column: name, table, key } if name == column.name => Some((table, key)),
                    _ => None,
                });
                if let Some((table, key)) = parent {
                    return Some(json!({"fields":[column.name],"reference":{"resource":table,"fields":[key]},"relation":"parent"}));
                }
                column.reference.as_ref().map(|target| {
                    let (fields, keys) = if target == "resource_identity" {
                        (
                            vec![format!("{}.kind", column.name), format!("{}.home", column.name), column.name.clone()],
                            vec!["resource.kind", "resource.home", "resource.name"],
                        )
                    } else {
                        (vec![format!("{}.home", column.name), column.name.clone()], vec!["resource.home", "resource.name"])
                    };
                    let mut key = json!({"fields":fields,"reference":{"resource":target,"fields":keys}});
                    if this.described.iter().any(|mark| matches!(*mark, Described::FacetOf(name) if name == column.name)) {
                        key["relation"] = json!("facet-of");
                    }
                    key
                })
            })
            .collect();
        // A link through a read's own field is left out of a description that has no such field.
        let held = |name: &str| this.key.iter().chain(&this.columns).any(|column| column.name == name);
        let links = this.described.iter().filter_map(|mark| match *mark {
            Described::Link { table, fields } if fields.iter().all(|(field, _)| held(field)) => {
                let (fields, keys): (Vec<_>, Vec<_>) = fields.iter().copied().unzip();
                Some(json!({"fields":fields,"reference":{"resource":table,"fields":keys}}))
            }
            _ => None,
        });
        let foreign_keys: Vec<_> = foreign_keys.into_iter().chain(links).collect();
        let mut schema = json!({
            "title": this.title(),
            "fields": fields,
            "primaryKey": this.key.iter().map(|column| &column.name).collect::<Vec<_>>(),
            "foreignKeys": foreign_keys,
        });
        if let Some((_, holds)) = this.titled() {
            schema["description"] = json!(holds);
        }
        if let Some(subject) = &this.subject {
            schema["subject"] = json!({"field": subject.field});
            if let Some(kind) = subject.kind {
                schema["subject"]["kind"] = json!(kind.as_str());
            }
        }
        let abouts: Vec<_> = this
            .described
            .iter()
            .filter_map(|mark| {
                let Described::About { column, kind, fills } = *mark else { return None };
                let mut about = json!({"kind": kind.as_str(), "field": column});
                if !fills.is_empty() {
                    let fill = |(param, field, segment): &(&str, &str, OpenKind)| {
                        (param.to_string(), json!({"field": field, "segment": segment.as_str()}))
                    };
                    about["fills"] = Value::Object(fills.iter().map(fill).collect());
                }
                Some(about)
            })
            .collect();
        if !abouts.is_empty() {
            schema["about"] = json!(abouts);
        }
        let facets: Vec<_> = this
            .described
            .iter()
            .filter_map(|mark| match *mark {
                Described::Facet { recipe, label, endpoint, state, reachable, reason, presentation } => {
                    let endpoint: BTreeMap<_, _> = endpoint.iter().copied().collect();
                    let mut facet =
                        json!({"recipe":recipe,"label":label,"endpoint":endpoint,"state":state,"reachable":reachable,"reason":reason});
                    if let Some(presentation) = presentation {
                        facet["presentation"] = json!(presentation);
                    }
                    Some(facet)
                }
                Described::Command { label, argv, presentation, reach } => {
                    let mut facet = json!({"recipe":"command","label":label,"argv":argv});
                    if let Some(presentation) = presentation {
                        facet["presentation"] = json!(presentation);
                    }
                    if let Some(Reach { state, reachable, reason }) = reach {
                        facet["state"] = json!(state);
                        facet["reachable"] = json!(reachable);
                        facet["reason"] = json!(reason);
                    }
                    Some(facet)
                }
                _ => None,
            })
            .collect();
        if !facets.is_empty() {
            schema["facets"] = json!(facets);
        }
        schema
    }
}

/// A category of an enum column: `{"value": "NeedsInput", "label": "Needs input", "level": "warn"}`.
fn category(value: &str, name: &str, levels: &[(&str, Level)]) -> Value {
    let mut label = String::new();
    for letter in name.chars() {
        match letter.is_uppercase() && !label.is_empty() {
            true => label.extend([' '].into_iter().chain(letter.to_lowercase())),
            false => label.push(letter),
        }
    }
    let mut category = json!({"value": value, "label": label});
    if let Some((_, level)) = levels.iter().find(|(levelled, _)| *levelled == name) {
        category["level"] = json!(level);
    }
    category
}

/// The name of the table holding the log of the kind whose root table is `root`.
fn log_name(root: &Table) -> String {
    format!("{}.log", root.name)
}

/// What `table` of `set` is called, after the tables it belongs to where it says nothing itself.
fn called(set: &crate::TableSet, table: &Table) -> String {
    match table.parent.filter(|_| table.titled().is_none()) {
        Some(above) => format!("{}: {}", called(set, &set.tables[above]), lower(&heading(&table.field))),
        None => table.title(),
    }
}

/// `title` inside a sentence: its first letter small, unless its first word is an acronym.
fn lower(title: &str) -> String {
    let mut letters = title.chars();
    match (letters.next(), letters.clone().next()) {
        (Some(first), second) if !second.is_some_and(char::is_uppercase) => first.to_lowercase().chain(letters).collect(),
        _ => title.to_owned(),
    }
}

impl crate::TableSet {
    /// Render a table with the ancestor relation already present in the descriptor.
    /// Resource-backed wire tables add the natural owner tuple in place of SQLite's id.
    /// A table that names itself nothing is called after the one it belongs to, and a log's
    /// entries name the records they are of.
    pub fn frictionless(&self, table: &Table) -> Value {
        let mut schema = table.frictionless();
        let root = &self.tables[0];
        if table.name == log_name(root) {
            schema["title"] = json!(format!("{}: log", root.title()));
            schema["description"] = json!(format!("Every change made to {}, in order.", lower(&root.title())));
            let record = json!({"fields":["home","name"],"reference":{"resource":root.name,"fields":["resource.home","resource.name"]}});
            schema["foreignKeys"].as_array_mut().expect("foreign keys").push(record);
        }
        if let Some(source) = self.tables.iter().find(|source| source.name == table.name) {
            if let Some(parent) = source.parent.map(|index| &self.tables[index]) {
                if table.titled().is_none() {
                    schema["title"] = json!(called(self, source));
                    schema["description"] =
                        json!(format!("The {} of each row of {}.", lower(&heading(&source.field)), called(self, parent)));
                }
                let owner = table.key.iter().any(|column| column.name == "resource.home");
                let mut fields: Vec<String> = if owner { vec!["resource.home".into(), "resource.name".into()] } else { vec![] };
                let mut target = fields.clone();
                fields.extend(source.with_natural_references().parent_key().iter().map(|column| column.name.clone()));
                target.extend(parent.with_natural_references().key.iter().map(|column| column.name.clone()));
                schema["foreignKeys"]
                    .as_array_mut()
                    .expect("foreign keys")
                    .push(json!({"fields":fields,"reference":{"resource":parent.name,"fields":target}}));
            }
        }
        schema
    }
    /// The kind's projection of the per-home event log; its key stays natural and portable. Its
    /// enum columns take their values from [`TableSet::log_table`]: `cause` holds the log's
    /// codes, while `edge`, `from` and `to` hold the names the readable `log_view` already reads
    /// through `codes`, so [`Table::readable`] names all four alike.
    pub fn log_projection(&self) -> Table {
        let log = self.log_table();
        let categories = |name: &str| log.columns.iter().find(|column| column.name == name).expect("log column").categories.clone();
        let named = |name: &str| categories(name).into_iter().map(|(_, name)| (name.clone(), name)).collect();
        let mut layout = Layout::description(&log_name(&self.tables[0]));
        layout.key(|layout| {
            layout.column("home", ColumnType::Text, true);
            layout.column("sequence", ColumnType::Integer, true);
            layout.role("sequence");
        });
        layout.column("name", ColumnType::Text, false);
        layout.categories("cause", categories("cause"), true);
        layout.categories("edge", named("edge"), false);
        layout.categories("from", named("from"), false);
        layout.role("transition-from");
        layout.categories("to", named("to"), false);
        layout.role("transition-to");
        layout.column("at", ColumnType::Timestamp, true);
        // Who asked for the change: null where flotilla made it itself, or its change does not say.
        layout.column("by", ColumnType::Text, false);
        layout.finish().tables.remove(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{KindCode, TableRole, TableSet};
    #[test]
    fn rendering_preserves_enriched_column_metadata() {
        let mut layout = Layout::description("sample");
        layout.key(|layout| layout.column("state", ColumnType::Code(vec!["r".into()]), true));
        let mut table = layout.finish().tables.remove(0);
        table.key[0].categories.push(("r".into(), "Running".into()));
        table.key[0].reference = Some("Agent".into());
        table.key[0].add_role("sequence");
        table.key[0].properties.insert("title".into(), json!("State"));
        let schema = table.frictionless();
        let field = schema["fields"].as_array().unwrap().iter().find(|field| field["name"] == "state").unwrap();
        assert_eq!(field["constraints"], json!({"required": true, "enum": ["r"]}));
        assert!(field.get("categories").is_none());
        assert!(field.get("reference").is_none());
        assert_eq!(schema["foreignKeys"][0]["reference"]["resource"], "Agent");
        assert_eq!(schema["foreignKeys"][0]["fields"], json!(["state.home", "state"]));
        assert_eq!(field["roles"], json!(["key", "sequence"]));
        assert_eq!(field["title"], "State");
    }
    // #4199: a table that declares a subject names its kind and address field; one that
    // declares none has no `subject`, and only an address column can be the subject field.
    #[test]
    fn a_declared_subject_names_its_kind_and_address_field() {
        let sample = |subject: Option<&str>| {
            let mut layout = Layout::description("sample");
            layout.key(|layout| layout.column("name", ColumnType::Text, true));
            layout.column("address", ColumnType::Text, true);
            layout.address();
            if let Some(field) = subject {
                layout.subject(flotilla_address::Kind::Session, field);
            }
            layout.finish().tables.remove(0).frictionless()
        };
        assert_eq!(sample(Some("address"))["subject"], json!({"kind": "session", "field": "address"}));
        assert!(sample(None).get("subject").is_none());
        // binnacle#422: a table of mixed kinds names only the field.
        let mut mixed = Layout::description("sample");
        mixed.key(|layout| layout.column("name", ColumnType::Text, true));
        mixed.column("address", ColumnType::Text, true);
        mixed.address();
        let mut mixed = mixed.finish().tables.remove(0);
        mixed.declare_subject(None, "address");
        assert_eq!(mixed.frictionless()["subject"], json!({"field": "address"}));
        assert!(std::panic::catch_unwind(|| sample(Some("name"))).is_err(), "a text key is no address");
    }
    // A table says what else its rows are about, and what they give those subjects' verbs.
    #[test]
    fn a_table_says_what_else_its_rows_are_about() {
        const CONVOY: OpenKind = OpenKind::new("convoy");
        const ROLE: OpenKind = OpenKind::new("role");
        // Declared by another publisher: flotilla has no such kind.
        const SURFACE: OpenKind = OpenKind::new("surface");
        let mut layout = Layout::description("sample");
        layout.key(|layout| layout.column("name", ColumnType::Text, true));
        for column in ["convoy", "crew"] {
            layout.column(column, ColumnType::Text, false);
        }
        let mut table = layout.finish().tables.remove(0);
        assert!(table.frictionless().get("about").is_none());
        table.described = vec![
            Described::About { column: "convoy", kind: CONVOY, fills: &[("role", "crew", ROLE)] },
            Described::About { column: "crew", kind: SURFACE, fills: &[] },
        ];
        assert_eq!(
            table.frictionless()["about"],
            json!([
                {"kind": "convoy", "field": "convoy", "fills": {"role": {"field": "crew", "segment": "role"}}},
                {"kind": "surface", "field": "crew"},
            ])
        );
    }
    // Behaviour (#577): a table is called what it says, else by its name's words; one in a set that
    // says nothing is called after the table it belongs to, and a log after the kind.
    #[test]
    fn a_table_is_called_what_it_says_or_after_what_it_belongs_to() {
        let mut layout = Layout::root("host_status", KindCode::new("hs"));
        layout.table("open_ports", TableRole::Child, |layout| {
            layout.key(|layout| layout.column("key", ColumnType::Text, true));
        });
        let mut set = layout.finish();
        let named = |set: &TableSet, at: usize| {
            let schema = set.frictionless(&set.tables[at]);
            (schema["title"].as_str().unwrap().to_owned(), schema.get("description").and_then(Value::as_str).map(str::to_owned))
        };
        assert_eq!(named(&set, 0), ("Host status".to_owned(), None));
        assert_eq!(named(&set, 1).0, "Host status: open ports");
        set.tables[0].described.push(Described::Titled { title: "Hosts", holds: "The machines." });
        assert_eq!(named(&set, 0), ("Hosts".to_owned(), Some("The machines.".to_owned())));
        assert_eq!(named(&set, 1), ("Hosts: open ports".to_owned(), Some("The open ports of each row of Hosts.".to_owned())));
        set.tables[1].described.push(Described::Titled { title: "Ports", holds: "The ports in use." });
        assert_eq!(named(&set, 1), ("Ports".to_owned(), Some("The ports in use.".to_owned())));

        let log = set.frictionless(&set.log_projection());
        assert_eq!(log["title"], "Hosts: log");
        assert_eq!(log["description"], "Every change made to hosts, in order.");
        assert_eq!(
            log["foreignKeys"],
            json!([{"fields": ["home", "name"], "reference": {"resource": "host_status", "fields": ["resource.home", "resource.name"]}}])
        );
    }
    // Behaviour (#577): a declared link is a foreign key without a relation, so nothing takes it for
    // a parent; one through a field the table does not have is left out.
    #[test]
    fn a_declared_link_is_a_foreign_key_with_no_relation() {
        let mut layout = Layout::description("vessel");
        layout.key(|layout| layout.column("name", ColumnType::Text, true));
        layout.column("host", ColumnType::Text, false);
        let mut table = layout.finish().tables.remove(0);
        table.described = vec![
            Described::Link { table: "host", fields: &[("host", "resource.name")] },
            Described::Link { table: "convoy", fields: &[("convoy", "resource.name")] },
        ];
        assert_eq!(
            table.frictionless()["foreignKeys"],
            json!([{"fields": ["host"], "reference": {"resource": "host", "fields": ["resource.name"]}}])
        );
    }
    // ADR 0067: field types come from the descriptor, independent of source. Generate
    // every native type and both nullabilities; semantic extensions survive rendering.
    #[hegel::test]
    fn descriptor_rendering_preserves_native_types_and_meaning(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let cases = [
            (ColumnType::Integer, "integer"),
            (ColumnType::Number, "number"),
            (ColumnType::Bool, "boolean"),
            (ColumnType::Text, "string"),
            (ColumnType::Timestamp, "datetime"),
            (ColumnType::Blob, "string"),
            (ColumnType::Frozen, "object"),
            (ColumnType::Cbor, "object"),
            (ColumnType::Interned(crate::HOME_DOMAIN), "string"),
            (ColumnType::Ref, "string"),
            (ColumnType::Code(vec!["a".into()]), "string"),
            (ColumnType::Interned(crate::ADDRESS_DOMAIN), "address"),
        ];
        let index = tc.draw(gs::integers::<usize>().min_value(0).max_value(cases.len() - 1));
        let nullable = tc.draw(gs::booleans());
        let (ty, expected) = &cases[index];
        let mut layout = Layout::description("sample");
        layout.key(|layout| layout.column("name", ColumnType::Text, true));
        layout.column("value", ty.clone(), !nullable);
        if *expected == "address" {
            layout.address();
        }
        layout.property("unit", json!("By"));
        layout.property("title", json!("Size"));
        let table = layout.finish().tables.remove(0);
        let schema = table.frictionless();
        assert_eq!(schema["primaryKey"], json!(["name"]));
        let field = schema["fields"].as_array().unwrap().iter().find(|field| field["name"] == "value").unwrap();
        assert_eq!(field["type"], *expected);
        assert_eq!(field["constraints"]["required"], !nullable);
        assert_eq!(field["constraints"].get("enum").is_some(), matches!(ty, ColumnType::Code(_)));
        assert_eq!(field["unit"], "By");
        assert_eq!(field["title"], "Size");
    }

    // #4214: the rows wire names enum values. Generate an enum column with distinct codes and
    // names, in key or data position, beside a plain column: the readable table declares the
    // names, in code order, as the column's values and its Frictionless `constraints.enum`,
    // and changes nothing else.
    #[hegel::test]
    fn readable_tables_declare_names_in_place_of_codes(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let count = tc.draw(gs::integers::<usize>().min_value(1).max_value(6));
        let categories: Vec<(String, String)> = (0..count).map(|index| (format!("c{index}"), format!("Name{index}"))).collect();
        let key = tc.draw(gs::booleans());
        let mut layout = Layout::description("sample");
        layout.key(|layout| {
            layout.column("name", ColumnType::Text, true);
            if key {
                layout.categories("state", categories.clone(), true);
            }
        });
        if !key {
            layout.categories("state", categories.clone(), tc.draw(gs::booleans()));
        }
        layout.column("note", ColumnType::Text, false);
        let table = layout.finish().tables.remove(0);
        let readable = table.readable();
        let names: Vec<String> = categories.iter().map(|(_, name)| name.clone()).collect();
        let state = |table: &Table| table.key.iter().chain(&table.columns).find(|column| column.name == "state").unwrap().clone();
        assert_eq!(state(&readable).ty, ColumnType::Code(names.clone()));
        assert_eq!(state(&readable).categories, names.iter().map(|name| (name.clone(), name.clone())).collect::<Vec<_>>());
        assert_eq!(readable.readable(), readable, "naming is idempotent");
        let schema = readable.frictionless();
        let field = schema["fields"].as_array().unwrap().iter().find(|field| field["name"] == "state").unwrap();
        assert_eq!(field["constraints"]["enum"], json!(names));
        let mut restored = readable.clone();
        for column in restored.key.iter_mut().chain(&mut restored.columns).filter(|column| column.name == "state") {
            *column = state(&table);
        }
        assert_eq!(restored, table, "only the enum column changes");
    }
}

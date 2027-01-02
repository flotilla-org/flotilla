//! Writes the connecting code for the calls and streams that wit/provider.wit describes, for both
//! forms and both sides, and the interface's name:
//!
//! - `calls.rs`: a trait for each direction, and their native form.
//! - `guest.rs`: their WebAssembly form in a provider file, over wit-bindgen's.
//! - `host.rs`: a macro with their WebAssembly form in drydock-host, over wasmtime's, so that no
//!   provider file is built with wasmtime.
//!
//! What each call does with its arguments is written by hand, once for all calls.
#[path = "build/hash.rs"]
mod hash;
use std::{
    env,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};
use wit_parser::{Function, InterfaceId, Resolve, Type, TypeDefKind, WorldItem};

const WIT: &str = "wit/provider.wit";
/// What crosses as JSON, or in a form of our own.
const RECORDS: [&str; 4] = ["../drydock-protocol/src", "src/cross.rs", "src/frames.rs", "src/records.rs"];

fn main() {
    let mut sources = Vec::new();
    for path in RECORDS.map(Path::new) {
        println!("cargo:rerun-if-changed={}", path.display());
        let files =
            if path.is_dir() { fs::read_dir(path).unwrap().map(|file| file.unwrap().path()).collect() } else { vec![path.to_owned()] };
        sources.extend(files);
    }
    sources.sort_by_key(|path| path.file_name().unwrap().to_owned());
    let sources: Vec<String> = sources.iter().map(|path| fs::read_to_string(path).unwrap()).collect();
    println!("cargo:rerun-if-changed={WIT}");
    println!("cargo:rerun-if-changed=build");
    let wit = fs::read_to_string(WIT).unwrap();

    let mut resolve = Resolve::default();
    let package = resolve.push_str(WIT, &wit).unwrap();
    let world = &resolve.worlds[resolve.packages[package].worlds["provider"]];
    let interface = |items: Vec<&WorldItem>, name: &str| {
        let found = items.into_iter().find_map(|item| match item {
            WorldItem::Interface { id, .. } if resolve.interfaces[*id].name.as_deref() == Some(name) => Some(*id),
            _ => None,
        });
        calls(&resolve, found.expect("the world has it"))
    };
    let part = interface(world.exports.values().collect(), "part");
    let program = interface(world.imports.values().collect(), "program");

    let name = format!("drydock provider, calls {}, records {}", hash::wit(&wit), hash::rust(sources.iter().map(String::as_str)));
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("calls.rs"), native(&name, &part, &program)).unwrap();
    fs::write(out.join("guest.rs"), guest(&part, &program)).unwrap();
    fs::write(out.join("host.rs"), host(&wit, &part, &program)).unwrap();
}

struct Call {
    name: String,
    docs: String,
    /// Names, and types with `$body` for a stream.
    params: Vec<(String, String)>,
    result: String,
}
/// An interface's calls, without the number each takes and without `cancel`, which has no other.
fn calls(resolve: &Resolve, interface: InterfaceId) -> Vec<Call> {
    let call = |function: &Function| Call {
        name: function.name.replace('-', "_"),
        docs: function
            .docs
            .contents
            .iter()
            .flat_map(|docs| docs.lines())
            .fold(String::new(), |docs, line| docs + "    /// " + line.trim() + "\n"),
        params: function
            .params
            .iter()
            .filter(|param| param.name != "call")
            .map(|param| (param.name.replace('-', "_"), rust(resolve, param.ty)))
            .collect(),
        result: function.result.map_or("()".into(), |result| rust(resolve, result)),
    };
    resolve.interfaces[interface].functions.values().map(call).filter(|call| call.name != "cancel").collect()
}
fn rust(resolve: &Resolve, ty: Type) -> String {
    let part = |ty: &Option<Type>| ty.map_or("()".into(), |ty| rust(resolve, ty));
    match ty {
        Type::Bool => "bool".into(),
        Type::U16 => "u16".into(),
        Type::U64 => "u64".into(),
        Type::U8 => "u8".into(),
        Type::String => "String".into(),
        Type::Id(id) => match &resolve.types[id] {
            named if named.name.as_deref() == Some("body") => "$body".into(),
            other => match &other.kind {
                TypeDefKind::Type(ty) => rust(resolve, *ty),
                TypeDefKind::Option(ty) => format!("Option<{}>", rust(resolve, *ty)),
                TypeDefKind::List(ty) => format!("Vec<{}>", rust(resolve, *ty)),
                TypeDefKind::Result(result) => format!("Result<{}, {}>", part(&result.ok), part(&result.err)),
                TypeDefKind::Tuple(tuple) => {
                    format!("({})", tuple.types.iter().map(|ty| rust(resolve, *ty)).collect::<Vec<_>>().join(", "))
                }
                other => panic!("{} is not a type the calls use yet", other.as_str()),
            },
        },
        other => panic!("{other:?} is not a type the calls use yet"),
    }
}
impl Call {
    fn params(&self, body: &str) -> String {
        self.params.iter().fold(String::new(), |text, (name, ty)| text + ", " + name + ": " + &ty.replace("$body", body))
    }
    /// A tuple of the arguments, also as a pattern.
    fn tuple(&self) -> String {
        format!("({})", self.names())
    }
    fn names(&self) -> String {
        self.params.iter().fold(String::new(), |text, (name, _)| text + name + ", ")
    }
    fn signature(&self) -> String {
        format!(
            "fn {}(&self{}) -> crate::Answer<{}>",
            self.name,
            self.params("crate::Reader"),
            self.result.replace("$body", "crate::Reader")
        )
    }
}

fn native(interface: &str, part: &[Call], program: &[Call]) -> String {
    let mut text = format!(
        "/// What a file is built for: a hash of the calls, and one of the records.\n\
         pub const INTERFACE: &str = \"{interface}\";\n\
         /// The same for a native library, with rigging's table.\n\
         pub const NATIVE_INTERFACE: &str = \"native table 1, {interface}\";\n"
    );
    for (name, docs, calls) in
        [("Part", "The calls to a provider.", part), ("Program", "The calls a provider makes of drydock-host.", program)]
    {
        writeln!(text, "/// {docs}\npub trait {name}: Send + Sync + 'static {{").unwrap();
        for call in calls {
            writeln!(text, "{}    {};", call.docs, call.signature()).unwrap();
        }
        writeln!(text, "}}\n#[cfg(not(target_family = \"wasm\"))]\nimpl {name} for crate::native::Far {{").unwrap();
        for (method, call) in calls.iter().enumerate() {
            writeln!(text, "    {} {{ self.call({method}, {}) }}", call.signature(), call.tuple()).unwrap();
        }
        writeln!(
            text,
            "}}\n#[cfg(not(target_family = \"wasm\"))]\nimpl rigging_part::native::Serve for crate::native::Near<dyn {name}> {{"
        )
        .unwrap();
        text += "    fn call(&self, method: u32, message: rigging_part::native::Message) -> rigging_part::native::Answer {\n        match method {\n";
        for (method, call) in calls.iter().enumerate() {
            writeln!(
                text,
                "            {method} => crate::native::serve(message, |{}| self.0.{}({})),",
                call.tuple(),
                call.name,
                call.names()
            )
            .unwrap();
        }
        text += "            _ => unreachable!(\"the interface is the same on both sides\"),\n        }\n    }\n}\n";
    }
    text
}

fn guest(part: &[Call], program: &[Call]) -> String {
    let mut text = String::from("impl<M: crate::Holds> exports::drydock::provider::part::Guest for Component<M> {\n");
    for call in part {
        let result = call.result.replace("$body", "Body");
        writeln!(
            text,
            "    async fn {}(call: u64{}) -> {result} {{\n        run::<M, _, _>(call, {}, |part, {}| part.{}({})).await.unwrap_or_else(|| Err(String::new()))\n    }}",
            call.name,
            call.params("Body"),
            call.tuple(),
            call.tuple(),
            call.name,
            call.names()
        )
        .unwrap();
    }
    text += "    async fn cancel(call: u64) {\n        guest::cancel(call);\n    }\n}\nimpl crate::Program for Imports {\n";
    for call in program {
        let (name, tuple) = (&call.name, call.tuple());
        writeln!(text, "    {} {{ import({tuple}, |{tuple}| program::{name}({})) }}", call.signature(), call.names()).unwrap();
    }
    text + "}\n"
}

fn host(wit: &str, part: &[Call], program: &[Call]) -> String {
    let mut text = format!(
        "/// The calls' WebAssembly form in drydock-host. Where it is used, `$state` is what a store\n\
         /// holds, `$copy` a copy, and `imported` and `exported` carry one call.\n\
         #[macro_export]\nmacro_rules! wasm_host {{\n    ($state:ty, $copy:ty) => {{\n\
         wasmtime::component::bindgen!({{\n    inline: r#\"{wit}\"#,\n    world: \"provider\",\n    imports: {{ default: async | store | trappable }},\n    exports: {{ default: async | store }},\n}});\n\
         impl drydock::provider::types::Host for $state {{}}\nimpl drydock::provider::program::Host for $state {{}}\n\
         impl<T: Send + 'static> drydock::provider::program::HostWithStore<T> for wasmtime::component::HasSelf<$state> {{\n"
    );
    for call in program {
        let tuple = call.tuple();
        writeln!(
            text,
            "    async fn {}(accessor: &wasmtime::component::Accessor<T, Self>{}) -> wasmtime::Result<{}> {{\n        imported(accessor, {tuple}, |program, {tuple}| program.{}({})).await\n    }}",
            call.name,
            call.params("Body"),
            call.result.replace("$body", "Body"),
            call.name,
            call.names()
        )
        .unwrap();
    }
    text += "}\nimpl $crate::Part for $copy {\n";
    for call in part {
        let tuple = call.tuple();
        writeln!(
            text,
            "    {} {{\n        exported(self, {tuple}, |part, accessor, call, {tuple}| Box::pin(part.call_{}(accessor, call, {})))\n    }}",
            call.signature().replace("crate::", "$crate::"),
            call.name,
            call.names()
        )
        .unwrap();
    }
    text + "}\n    };\n}\n"
}

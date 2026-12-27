//! `.proto` files compiled into a pool of types, without `protoc`.

use prost_reflect::{DescriptorPool, FieldDescriptor, Kind, MessageDescriptor};
use protox::file::{ChainFileResolver, File, FileResolver, GoogleFileResolver};
use relay_api::decode::Method;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::fmt;

/// Blocks nested deeper than this are refused before the parser, which recurses,
/// sees them.
const NESTING: usize = 64;
/// The compiler follows imports by recursion, so it gets a stack of its own.
const STACK: usize = 32 << 20;
/// Values in an example. Types that fan out would otherwise grow without end.
const EXAMPLE_VALUES: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaError {
    /// The file that is wrong, if it is known.
    pub file: Option<String>,
    /// With the line and column where the compiler says them.
    pub message: String,
}

impl fmt::Display for SchemaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.file {
            Some(file) if !self.message.starts_with(file.as_str()) => {
                write!(f, "{file}: {}", self.message)
            }
            _ => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for SchemaError {}

/// What one of the user's files declares.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FileSummary {
    pub package: String,
    pub messages: Vec<String>,
    pub methods: Vec<Method>,
}

/// A compiled set of files, with Google's well-known types.
#[derive(Debug, Clone, Default)]
pub struct Schemas {
    pool: DescriptorPool,
    files: BTreeMap<String, FileSummary>,
    methods: Vec<Method>,
}

struct Sources(HashMap<String, String>);

impl FileResolver for Sources {
    fn open_file(&self, name: &str) -> Result<File, protox::Error> {
        match self.0.get(name) {
            Some(source) => File::from_source(name, source),
            None => Err(protox::Error::file_not_found(name)),
        }
    }
}

/// How deeply the brackets of a source nest, outside comments and strings.
fn nesting(source: &str) -> usize {
    let mut chars = source.chars().peekable();
    let (mut depth, mut most) = (0_usize, 0_usize);
    while let Some(c) = chars.next() {
        match c {
            '"' | '\'' => {
                while let Some(d) = chars.next() {
                    if d == '\\' {
                        chars.next();
                    } else if d == c || d == '\n' {
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'/') => {
                chars.by_ref().find(|&d| d == '\n');
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut star = false;
                chars.by_ref().find(|&d| {
                    let end = star && d == '/';
                    star = d == '*';
                    end
                });
            }
            '{' | '[' | '(' | '<' => {
                depth += 1;
                most = most.max(depth);
            }
            '}' | ']' | ')' | '>' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    most
}

/// The files that `source` imports, if it can be parsed.
pub fn imports(name: &str, source: &str) -> Vec<String> {
    if nesting(source) > NESTING {
        return Vec::new();
    }
    File::from_source(name, source)
        .map(|file| file.file_descriptor_proto().dependency.clone())
        .unwrap_or_default()
}

impl Schemas {
    /// Compiles `files`, each a path and its source. All of them or none.
    pub fn compile<'a>(
        files: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Result<Self, SchemaError> {
        let mut sources = HashMap::new();
        let mut paths = Vec::new();
        for (path, source) in files {
            if nesting(source) > NESTING {
                return Err(SchemaError {
                    file: Some(path.to_owned()),
                    message: format!("nested more than {NESTING} deep"),
                });
            }
            paths.push(path.to_owned());
            sources.insert(path.to_owned(), source.to_owned());
        }
        paths.sort();
        let fault = |message: &str| SchemaError {
            file: None,
            message: message.to_owned(),
        };
        std::thread::Builder::new()
            .stack_size(STACK)
            .spawn(move || Self::build(sources, paths))
            .map_err(|_| fault("the compiler could not start"))?
            .join()
            .unwrap_or_else(|_| Err(fault("the compiler failed on these files")))
    }

    fn build(sources: HashMap<String, String>, paths: Vec<String>) -> Result<Self, SchemaError> {
        let mut resolver = ChainFileResolver::new();
        resolver.add(Sources(sources));
        resolver.add(GoogleFileResolver::new());
        let mut compiler = protox::Compiler::with_file_resolver(resolver);
        compiler.include_imports(true).include_source_info(true);
        for path in &paths {
            compiler.open_file(path).map_err(|error| SchemaError {
                file: Some(error.file().unwrap_or(path).to_owned()),
                // The debug form is the one with the line.
                message: format!("{error:?}"),
            })?;
        }
        let mut pool = compiler.descriptor_pool();
        // Error and control types are often Google's, whether a file imports them or
        // not.
        for name in [
            "any",
            "duration",
            "empty",
            "struct",
            "timestamp",
            "wrappers",
        ] {
            let name = format!("google/protobuf/{name}.proto");
            if pool.get_file_by_name(&name).is_none() {
                if let Ok(file) = GoogleFileResolver::new().open_file(&name) {
                    let _ = pool.add_file_descriptor_proto(file.file_descriptor_proto().clone());
                }
            }
        }
        let mut files = BTreeMap::new();
        let mut methods = Vec::new();
        for path in paths {
            let Some(file) = pool.get_file_by_name(&path) else {
                continue;
            };
            let mut summary = FileSummary {
                package: file.package_name().to_owned(),
                ..FileSummary::default()
            };
            let mut waiting: Vec<MessageDescriptor> = file.messages().collect();
            waiting.reverse();
            while let Some(message) = waiting.pop() {
                if message.is_map_entry() {
                    continue;
                }
                summary.messages.push(message.full_name().to_owned());
                let at = waiting.len();
                waiting.extend(message.child_messages());
                waiting[at..].reverse();
            }
            for service in file.services() {
                for method in service.methods() {
                    summary.methods.push(Method {
                        path: format!("{}/{}", service.full_name(), method.name()),
                        input: method.input().full_name().to_owned(),
                        output: method.output().full_name().to_owned(),
                        client_streams: method.is_client_streaming(),
                        server_streams: method.is_server_streaming(),
                    });
                }
            }
            methods.extend(summary.methods.iter().cloned());
            files.insert(path, summary);
        }
        Ok(Self {
            pool,
            files,
            methods,
        })
    }

    pub fn message(&self, type_name: &str) -> Option<MessageDescriptor> {
        self.pool
            .get_message_by_name(type_name.trim_start_matches('.'))
    }

    /// What the file at `path` declares.
    pub fn file(&self, path: &str) -> Option<&FileSummary> {
        self.files.get(path)
    }

    /// The methods of all files.
    pub fn methods(&self) -> &[Method] {
        &self.methods
    }

    /// Every message type that the user's files declare, by full name, sorted.
    pub fn type_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .files
            .values()
            .flat_map(|file| file.messages.iter().cloned())
            .collect();
        names.sort();
        names
    }

    /// An example of a type as JSON, with every field (the first of each `oneof`).
    pub fn example(&self, type_name: &str) -> Option<String> {
        let message = self.message(type_name)?;
        let mut left = EXAMPLE_VALUES;
        let value = example_message(&message, &mut Vec::new(), &mut left);
        serde_json::to_string_pretty(&value).ok()
    }
}

/// How the well-known types look in JSON.
fn well_known(name: &str) -> Option<Value> {
    Some(match name.strip_prefix("google.protobuf.")? {
        "Timestamp" => json!("1970-01-01T00:00:00Z"),
        "Duration" => json!("0s"),
        "Value" => Value::Null,
        "ListValue" => json!([]),
        "Struct" | "Empty" => json!({}),
        "FieldMask" => json!(""),
        "Any" => json!({ "@type": "type.googleapis.com/google.protobuf.Empty", "value": {} }),
        "StringValue" | "BytesValue" => json!(""),
        "BoolValue" => json!(false),
        "Int32Value" | "UInt32Value" | "FloatValue" | "DoubleValue" => json!(0),
        "Int64Value" | "UInt64Value" => json!("0"),
        _ => return None,
    })
}

fn example_message(
    message: &MessageDescriptor,
    inside: &mut Vec<String>,
    left: &mut usize,
) -> Value {
    if let Some(value) = well_known(message.full_name()) {
        return value;
    }
    let mut object = Map::new();
    let name = message.full_name().to_owned();
    // A type within itself ends here.
    if inside.contains(&name) || inside.len() >= 16 {
        return Value::Object(object);
    }
    inside.push(name);
    let mut fields: Vec<FieldDescriptor> = message.fields().collect();
    fields.sort_by_key(FieldDescriptor::number);
    let mut chosen = Vec::new();
    for field in fields {
        if *left == 0 {
            break;
        }
        if let Some(oneof) = field.containing_oneof() {
            if chosen.contains(&oneof.name().to_owned()) {
                continue;
            }
            chosen.push(oneof.name().to_owned());
        }
        *left -= 1;
        let value = if field.is_map() {
            let mut entry = Map::new();
            if let Kind::Message(pair) = field.kind() {
                let value = pair.map_entry_value_field();
                let key = match pair.map_entry_key_field().kind() {
                    Kind::String => "key",
                    Kind::Bool => "false",
                    _ => "0",
                };
                entry.insert(key.to_owned(), example_value(&value, inside, left));
            }
            Value::Object(entry)
        } else if field.is_list() {
            Value::Array(vec![example_value(&field, inside, left)])
        } else {
            example_value(&field, inside, left)
        };
        object.insert(field.json_name().to_owned(), value);
    }
    inside.pop();
    Value::Object(object)
}

fn example_value(field: &FieldDescriptor, inside: &mut Vec<String>, left: &mut usize) -> Value {
    match field.kind() {
        Kind::Message(message) => example_message(&message, inside, left),
        Kind::Enum(e) => match e.values().next() {
            Some(_) if e.full_name() == "google.protobuf.NullValue" => Value::Null,
            Some(value) => json!(value.name()),
            None => json!(0),
        },
        Kind::Bool => json!(false),
        Kind::String | Kind::Bytes => json!(""),
        Kind::Int64 | Kind::Uint64 | Kind::Sint64 | Kind::Fixed64 | Kind::Sfixed64 => json!("0"),
        _ => json!(0),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const SHOP: &str = r#"syntax = "proto3";
package shop.v1;
import "google/protobuf/any.proto";
import "google/protobuf/timestamp.proto";
import "shop/v1/money.proto";

message GetOrderRequest { string order_id = 1; }
message Order {
  string order_id = 1;
  repeated Line lines = 2;
  Money total = 3;
  int64 version = 4;
  google.protobuf.Timestamp placed_at = 5;
  google.protobuf.Any extra = 6;
  map<string, string> labels = 7;
  oneof payment { string card = 8; string voucher = 9; }
  bytes signature = 10;
  Status status = 11;
  message Line { string sku = 1; uint32 quantity = 2; }
}
enum Status { STATUS_UNKNOWN = 0; STATUS_PAID = 1; }
message Node { repeated Node children = 1; Node next = 2; string name = 3; }
message Error { int32 code = 1; string message = 2; }
message Window { uint32 receive_window = 1; }
message Control { uint32 credit = 1; bool close = 2; }
message Item { string data = 1; }
message Empty {}
service Orders {
  rpc Get(GetOrderRequest) returns (Order);
  rpc Watch(stream Item) returns (stream Item);
}
"#;

    pub(crate) const MONEY: &str = r#"syntax = "proto3";
package shop.v1;
message Money { string currency = 1; int64 units = 2; }
"#;

    pub(crate) fn shop() -> Schemas {
        Schemas::compile([
            ("shop/v1/orders.proto", SHOP),
            ("shop/v1/money.proto", MONEY),
        ])
        .unwrap()
    }

    #[test]
    fn files_list_what_they_declare() {
        let schemas = shop();
        let file = schemas.file("shop/v1/orders.proto").unwrap();
        assert_eq!(file.package, "shop.v1");
        assert!(file.messages.contains(&"shop.v1.Order.Line".into()));
        assert!(!file.messages.iter().any(|m| m.contains("LabelsEntry")));
        let watch = &file.methods[1];
        assert_eq!(watch.path, "shop.v1.Orders/Watch");
        assert!(watch.client_streams && watch.server_streams);
        assert!(schemas.message("google.protobuf.Empty").is_some());
    }

    #[test]
    fn an_error_names_the_file_and_the_line() {
        let bad = "syntax = \"proto3\";\nmessage A {\n  strin x = 1;\n}\n";
        let error = Schemas::compile([("a.proto", bad)]).unwrap_err();
        assert_eq!(error.file.as_deref(), Some("a.proto"));
        assert!(error.to_string().contains("a.proto:3:"), "{error}");
        let syntax = "syntax = \"proto3\";\nmessage {";
        let error = Schemas::compile([("b.proto", syntax)]).unwrap_err();
        assert!(error.to_string().contains("b.proto:2:"), "{error}");
        let lost = "syntax = \"proto3\";\nimport \"nowhere.proto\";\n";
        let error = Schemas::compile([("c.proto", lost)]).unwrap_err();
        let text = error.to_string();
        assert!(
            text.contains("c.proto:2:") && text.contains("nowhere.proto"),
            "{text}"
        );
    }

    #[test]
    fn hostile_sources_are_refused_not_followed() {
        let deep = format!(
            "syntax = \"proto3\";\n{}{}",
            "message A {".repeat(20_000),
            "}".repeat(20_000)
        );
        assert!(Schemas::compile([("deep.proto", deep.as_str())]).is_err());
        let chain: Vec<(String, String)> = (0..2000)
            .map(|i| {
                let import = if i < 1999 {
                    format!("import \"f{}.proto\";", i + 1)
                } else {
                    String::new()
                };
                (
                    format!("f{i}.proto"),
                    format!("syntax = \"proto3\"; {import}"),
                )
            })
            .collect();
        let files = chain.iter().map(|(a, b)| (a.as_str(), b.as_str()));
        assert!(Schemas::compile(files).is_ok());
    }

    #[test]
    fn examples_have_every_field_and_end() {
        let schemas = shop();
        let order: Value =
            serde_json::from_str(&schemas.example("shop.v1.Order").unwrap()).unwrap();
        for field in [
            "orderId", "lines", "total", "placedAt", "extra", "labels", "card",
        ] {
            assert!(order.get(field).is_some(), "{field}");
        }
        assert!(order.get("voucher").is_none(), "one of a oneof");
        let node = schemas.example("shop.v1.Node").unwrap();
        assert!(node.contains("children") && node.len() < 400, "{node}");
    }
}

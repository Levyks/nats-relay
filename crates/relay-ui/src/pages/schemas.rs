//! The `.proto` files of a cluster: their source and what they declare, added by
//! choosing, dropping or pasting them.

use crate::Relay;
use crate::parts::title_row;
use crate::words::{Failed, tell};
use relay_api::ClusterId;
use relay_api::decode::*;
use sagui::prelude::*;
use sagui::system::{self, FilePicker, PickedFile};
use sagui_icons as icons;

sagui_i18n::load! {
    en: "locales/schemas/en.toml",
    pt_br: "locales/schemas/pt-BR.toml",
}

const FILE_BYTES: usize = 256 << 10;

/// Where a chosen file belongs. A picker gives a name without folders, while
/// imports name a path, so the path that some file imports is taken.
fn path_for(name: &str, sources: &[&str], known: &[String]) -> String {
    let ends = format!("/{name}");
    let imported = sources.iter().flat_map(|source| {
        source.lines().filter_map(|line| {
            let rest = line.trim().strip_prefix("import ")?;
            rest.split(['"', '\'']).nth(1)
        })
    });
    let mut found: Vec<&str> = imported
        .chain(known.iter().map(String::as_str))
        .filter(|path| path.ends_with(&ends))
        .collect();
    found.sort_unstable();
    found.dedup();
    match found[..] {
        [only] => only.to_owned(),
        _ => name.to_owned(),
    }
}

/// The signals of the page, which outlive what the list shows.
#[derive(Clone, Copy)]
struct Page {
    relay: Relay,
    cluster: ClusterId,
    selected: RwSignal<Option<String>>,
    /// The files about to be added. Empty while the dialog is closed.
    adding: RwSignal<Vec<SchemaFile>>,
    failed: RwSignal<Option<Failed>>,
    deleting: RwSignal<Option<String>>,
    paths: RwSignal<Vec<String>>,
}

impl Page {
    fn take(self, files: Vec<PickedFile>) {
        let t = translations().page;
        let mut read = Vec::new();
        for file in files {
            let name = file.name().to_owned();
            if !name.ends_with(".proto") {
                self.relay.toasts.danger(t.only_proto.get());
                continue;
            }
            let text = file
                .read()
                .ok()
                .filter(|bytes| bytes.len() <= FILE_BYTES)
                .and_then(|bytes| String::from_utf8(bytes).ok());
            match text {
                Some(source) => read.push((name, source)),
                None => {
                    self.relay.toasts.danger(t.not_text(name).get());
                }
            }
        }
        if read.is_empty() {
            return;
        }
        let sources: Vec<&str> = read.iter().map(|(_, s)| s.as_str()).collect();
        let known = self.paths.get_untracked();
        let files = read
            .iter()
            .map(|(name, source)| SchemaFile {
                path: path_for(name, &sources, &known),
                source: source.clone(),
            })
            .collect();
        self.failed.set(None);
        self.adding.set(files);
    }

    fn pick(self) {
        let picker = FilePicker::new().kinds([".proto"]).multiple();
        if let Err(error) = system::pick_files(picker, move |files| self.take(files)) {
            self.relay.toasts.danger(error.to_string());
        }
    }

    fn paste(self) {
        self.failed.set(None);
        self.adding.set(vec![SchemaFile {
            path: String::new(),
            source: String::new(),
        }]);
    }
}

pub fn screen(relay: Relay, cluster: ClusterId, file: Option<String>) -> impl View {
    let page = Page {
        relay,
        cluster,
        selected: signal(file),
        adding: signal(Vec::new()),
        failed: signal(None),
        deleting: signal(None),
        paths: signal(Vec::new()),
    };
    relay.keep_address(cluster, move || crate::Page::Schemas(page.selected.get()));
    let list = load(move || relay.call(SchemaList { cluster }));
    Effect::new(move || {
        if let Some(all) = list.value() {
            let paths: Vec<String> = all.into_iter().map(|s| s.path).collect();
            page.paths.set_if_changed(paths);
        }
    });
    let body = list.view(move |all: Vec<Schema>| browser(page, all));
    let content = dock![
        header(page).dock_top(),
        card(body).padding(Insets::uniform(1.0))
    ]
    .spacing(16)
    .padding(Insets::uniform_xy(16.0, 16.0));
    let zone = drop_zone(content)
        .accept_extensions(["proto"])
        .on_files(move |files, _| {
            if relay.may_configure(cluster) {
                page.take(files);
            }
        });
    stack![zone, add_dialog(page, list), delete_dialog(page, list)]
}

fn header(page: Page) -> impl View {
    let t = translations().page;
    let title = move || {
        col![
            text(t.title).title(),
            text(t.subtitle).muted().wrap().caption()
        ]
        .gap(2)
    };
    let actions = move || {
        show(
            move || page.relay.may_configure(page.cluster),
            wrap_panel((
                button(t.paste)
                    .icon(icons::CLIPBOARD_LIST)
                    .on_click(move || page.paste()),
                button(t.add)
                    .icon(icons::UPLOAD)
                    .primary()
                    .on_click(move || page.pick()),
            ))
            .spacing_xy(8.0, 8.0),
        )
    };
    title_row(520.0, title, actions)
}

fn browser(page: Page, all: Vec<Schema>) -> AnyView {
    let t = translations().page;
    if all.is_empty() {
        return empty_state(t.empty_title).description(t.empty_line).boxed();
    }
    let selected = Binding::new(
        move || page.selected.get(),
        move |path: Option<String>| page.selected.set(path),
    );
    let rows = list(signal(all.clone()), |s: &Schema| s.path.clone())
        .format_label(|s| format!("{}, {}", s.path, s.package))
        .item(|row: Row<Schema>| {
            let schema = row.try_with(Clone::clone).expect("the row is there");
            let package = match schema.package.as_str() {
                "" => translations().page.no_package.get(),
                package => package.to_owned(),
            };
            col![
                text(schema.path)
                    .bold()
                    .trimming(TextTrimming::CharacterEllipsis),
                text(package).caption().muted().monospace(),
            ]
            .gap(2)
            .stretch()
            .padding(Insets::uniform_xy(8.0, 6.0))
        })
        .row_height(|_| 52.0)
        .separators()
        .selected(selected)
        .frameless()
        .accessible_label(t.files);
    let detail = dyn_view(
        move || page.selected.get(),
        move |chosen| {
            let found = chosen
                .as_ref()
                .and_then(|path| all.iter().find(|s| &s.path == path));
            match found {
                Some(schema) => file_view(page, schema.clone()).boxed(),
                None => empty_state(translations().page.choose).boxed(),
            }
        },
    );
    master_detail(
        Binding::new(
            move || page.selected.with(Option::is_some),
            move |open: bool| {
                if !open {
                    page.selected.set(None);
                }
            },
        ),
        rows,
        detail,
    )
    .empty(empty_state(t.choose))
    .min_list(220.0)
    .min_detail(360.0)
    .label(t.files)
    .boxed()
}

fn file_view(page: Page, schema: Schema) -> impl View {
    let t = translations().page;
    let (cluster, path) = (page.cluster, schema.path.clone());
    let source = load(move || {
        let path = path.clone();
        page.relay.call(SchemaSource { cluster, path })
    });
    let name = schema.path.clone();
    let title = move || text(name.clone()).heading().monospace().wrap();
    let path = schema.path.clone();
    let delete = move || {
        let path = path.clone();
        show(
            move || page.relay.may_configure(cluster),
            button(t.delete)
                .icon(icons::TRASH_2)
                .danger()
                .on_click(move || page.deleting.set(Some(path.clone()))),
        )
    };
    let mut parts: Vec<AnyView> = vec![title_row(420.0, title, delete).boxed()];
    parts.push(
        source
            .view(move |source: String| {
                code_box(source)
                    .language(syntax::PROTOBUF)
                    .rows(3, 22)
                    .accessible_label(translations().page.source)
            })
            .boxed(),
    );
    if !schema.methods.is_empty() {
        parts.push(text(t.methods).heading().boxed());
        parts.push(methods_table(schema.methods).boxed());
    }
    if !schema.messages.is_empty() {
        parts.push(text(t.messages).heading().boxed());
        let names = schema.messages.join("\n");
        parts.push(
            text_block(names)
                .monospace()
                .wrap()
                .selectable(true)
                .boxed(),
        );
    }
    scroll_viewer(
        column(parts)
            .gap(12)
            .stretch()
            .padding(Insets::uniform(16.0)),
    )
}

fn kind_of(method: &Method) -> sagui_i18n::Text {
    let t = translations().page;
    match (method.client_streams, method.server_streams) {
        (false, false) => t.unary,
        (true, false) => t.client_stream,
        (false, true) => t.server_stream,
        (true, true) => t.two_way,
    }
}

fn methods_table(methods: Vec<Method>) -> impl View {
    let t = translations().page;
    let short = |name: &str| name.rsplit('.').next().unwrap_or(name).to_owned();
    let columns = vec![
        Column::computed(t.method, |m: &Method| m.path.clone())
            .id("method")
            .flex(2.0)
            .min_width(140.0),
        Column::computed(t.kind, |m: &Method| kind_of(m).get())
            .id("kind")
            .flex(1.0)
            .hide_below(520),
        Column::computed(t.request, move |m: &Method| short(&m.input))
            .id("request")
            .flex(1.0),
        Column::computed(t.reply, move |m: &Method| short(&m.output))
            .id("reply")
            .flex(1.0),
    ];
    table(signal(methods), |m: &Method| m.path.clone())
        .columns(columns)
        .row_height(36.0)
        .row_lines()
        .max_rows(10)
        .accessible_label(t.methods)
}

fn add_dialog(page: Page, list: Load<Vec<Schema>>) -> impl View {
    let t = translations().page;
    let add = task(move |files: Vec<SchemaFile>| {
        let cluster = page.cluster;
        page.relay.call(SchemaAdd { cluster, files })
    })
    .on_success(move |()| {
        let count = page.adding.with_untracked(Vec::len);
        page.relay.toasts.success(t.added(count).get());
        page.adding.set(Vec::new());
        list.refresh();
    });
    let add = tell(add, page.failed);
    let open = Binding::new(
        move || page.adding.with(|a| !a.is_empty()),
        move |open: bool| {
            if !open {
                page.adding.set(Vec::new());
            }
        },
    );
    dialog(open, move || {
        let count = page.adding.with_untracked(Vec::len);
        let entry = move |i: usize| {
            let path = Binding::new(
                move || {
                    page.adding
                        .with(|a| a.get(i).map(|f| f.path.clone()))
                        .unwrap_or_default()
                },
                move |value: String| {
                    page.adding.update(|a| {
                        if let Some(file) = a.get_mut(i) {
                            file.path = value;
                        }
                    });
                },
            );
            text_input(path).label(t.path).hint(t.path_hint)
        };
        let mut fields: Vec<AnyView> = (0..count).map(|i| entry(i).boxed()).collect();
        // Many files are only named; one can be read and changed.
        if count == 1 {
            let source = Binding::new(
                move || {
                    page.adding
                        .with(|a| a.first().map(|f| f.source.clone()))
                        .unwrap_or_default()
                },
                move |value: String| {
                    page.adding.update(|a| {
                        if let Some(file) = a.first_mut() {
                            file.source = value;
                        }
                    });
                },
            );
            fields.push(
                code_box(source)
                    .language(syntax::PROTOBUF)
                    .label(t.source)
                    .rows(8, 14)
                    .boxed(),
            );
        }
        let fields = scroll_viewer(column(fields).gap(10).stretch()).max_height(420.0);
        let error = dyn_view(
            move || page.failed.get().map(|e| e.to_string()),
            |error| match error {
                Some(error) => info_bar(error.clone())
                    .title(translations().page.failed)
                    .danger()
                    .boxed(),
                None => col![].boxed(),
            },
        );
        col![
            fields,
            error,
            dialog_buttons((
                button(t.cancel).on_click(move || page.adding.set(Vec::new())),
                button(t.save)
                    .primary()
                    .busy(move || add.busy())
                    .on_click(move || add.run(page.adding.get_untracked())),
            )),
        ]
        .gap(12)
        .stretch()
    })
    .title(t.adding)
    .width(640.0)
}

fn delete_dialog(page: Page, list: Load<Vec<Schema>>) -> impl View {
    let t = translations().page;
    let delete = task(move |path: String| {
        let cluster = page.cluster;
        page.relay.call(SchemaDelete { cluster, path })
    })
    .on_success(move |()| {
        page.relay.toasts.success(t.deleted.get());
        page.selected.set(None);
        list.refresh();
    })
    .on_error(move |message| {
        page.relay.toasts.danger(message);
    });
    let open = Binding::new(
        move || page.deleting.with(Option::is_some),
        move |_| page.deleting.set(None),
    );
    dialog(open, move || {
        let path = page.deleting.get_untracked().unwrap_or_default();
        col![
            text(t.delete_line(path.clone())).wrap(),
            dialog_buttons((
                button(t.cancel).on_click(move || page.deleting.set(None)),
                button(t.delete).danger().on_click(move || {
                    delete.run(path.clone());
                    page.deleting.set(None);
                }),
            )),
        ]
        .gap(16)
        .stretch()
    })
    .title(t.delete_title)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picked_name_takes_the_path_that_imports_it() {
        let sources = ["import \"shop/v1/money.proto\";", ""];
        assert_eq!(
            path_for("money.proto", &sources, &[]),
            "shop/v1/money.proto"
        );
        let known = vec!["shop/v1/orders.proto".to_owned()];
        assert_eq!(
            path_for("orders.proto", &[], &known),
            "shop/v1/orders.proto"
        );
        let two = ["import \"a/x.proto\";", "import \"b/x.proto\";"];
        assert_eq!(path_for("x.proto", &two, &[]), "x.proto");
    }
}

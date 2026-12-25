//! Meddle, the Metta interface definition language: parser, checks and the
//! Rust code generator.
//!
//! A component declares each interface it exports in its own file,
//! `interfaces/<name>_vN.if`, holding exactly that interface, and the
//! functions of other components it calls in `interfaces/imports.if`, a list
//! of `uses` declarations. From an interface file the generator produces two
//! crates' worth of code (see [`emit`]); [`build`] does it from a crate's
//! build script, and the `meddler` tool does it by hand.
//!
//! # Language
//!
//! ```text
//! file      = { interface | uses } ;
//! interface = { doc } [ "local" ] "interface" name "{" { member } "}" ;
//! member    = { doc } ( alias | enum | record | exception | data | channel | placement | badged | method ) ;
//! data      = "data" number ";" ;
//! channel   = "channel" number "{" { queue } "}" ;
//! queue     = { doc } name ( "transmit" | "receive" | "duplex" ) [ number ] ";" ;
//! placement = "placement" number ";" ;
//! badged    = "badged" [ "by" "node" ] ";" ;
//! alias     = "type" type name ";" ;
//! enum      = "enum" name "{" name { "," name } [ "," ] "}" ;
//! record    = "record" name "{" { field ";" } "}" ;
//! exception = "exception" name "{" { field ";" } "}" ;
//! method    = name "(" [ field { "," field } ] ")"
//!             [ "lends" "(" kind name ")" ]
//!             [ "installs" "(" name ")" ]
//!             [ "returns" "(" [ field { "," field } ] ")" ]
//!             [ "raises" "(" name { "," name } ")" ] ";" ;
//! field     = { doc } type name ;
//! type      = [ name "." ] name [ "&" ] ;
//! uses      = "uses" name "via" provider { "or" provider }
//!             "{" name { "," name } [ "," ] "}" ;
//! provider  = "device" link { "," link } | "component" name | "role" name
//!           | "every" "max" number | "binding" ;
//! link      = name | string | "compatible" string | "parent" ;
//! ```
//!
//! `#` starts a comment, `##` a documentation comment for the item that
//! follows. Built-in types are `octet`, `card16`, `card32`, `card64`,
//! `int8`, `int16`, `int32`, `int64` and `boolean`. `T&` is a reference to
//! bytes in the interface's data area, passed as its address and length; it
//! is allowed only on parameters of `local` interfaces, which must declare the
//! area with `data <bytes>;` (whole pages, at most 64 KiB). Kickstart gives
//! each client of the interface one such area, mapped at the same address in
//! the client and its exporter.
//!
//! A `local` interface can also declare a `channel <pages> { ... }` block: an
//! io-channel (`libio-channel`) between each client and its exporter, for data
//! that flows without calls. The block names its queues, each with its mode
//! and a length in slots (more than 8; 32 when not given), which share
//! `<pages>` data pages (1 to 16). The interface crate generates
//! `ChannelQueues`, a `Channel` per queue in declaration order, and
//! `CHANNEL_CONTROL_PAGES`, the whole pages they take. Kickstart maps the
//! control pages and the data pages right after the data area, at the same
//! address in both. `channel 0 {}` has no queues and no pages, only the
//! channel's `EventCount`. The generated client reaches the channel as
//! `Bindings::channel`, and an exporter finds it in its `ExportedArea`
//! record.
//!
//! A function that takes a key from its caller says so in a `lends` clause:
//! `lends (key_table into)` or `lends (frame page)`, the kind being one of
//! `key_table` and `frame`. The key travels outside the argument words, through
//! `Invocation.CallWithKey`, so it is not a parameter; the generated Rust
//! passes it first, as a borrowed typed handle that is valid for the call only.
//! A function lends at most one key, and only in a `local` interface, which
//! must declare `placement <slots>;`: the slots of the exporter's table that
//! Kickstart reserves for each client, one for every key the client can have
//! lent at the same time (`1` while a client calls from one Thread).
//!
//! A function that lends a `key_table` can also fill it with the Invocation
//! keys of another `local` interface, one per function of that interface: it
//! says so in an `installs (interface)` clause and takes the slot to start at
//! as its `card32 first_slot` parameter. The exporter creates the keys itself,
//! from the entry addresses the installed interface's export macro lists
//! (`<interface>_entries`), and returns their values in the data area; the
//! clause generates no installing code, but the checker reads the installed
//! interface's file (`<name>.if`, found only in the include directories the
//! caller lists explicitly: `-I` of `meddler`, the `include` argument of the
//! build helpers) and cross-checks it: it must be `local` and `badged;` (its
//! functions need the badge to tell the installed resources apart), have
//! functions, and declare the same data area size as the installing interface.
//! The installed interface's fingerprint is part of the installing interface's
//! type code, so a change to one changes the other. The installed interface
//! says `badged;` so its functions learn which key (which pipe) they were
//! called through: each receives the key's badge as its first parameter.
//!
//! A type of another interface is named by both: `log_v1.level`. It must be
//! one of that interface's enums; the checker reads that interface's file from
//! the include directories, as for `installs`, and its fingerprint is part of
//! this interface's type code. The generated code names the type in that
//! interface's module (`super::log_v1::Level`), so both interfaces are
//! generated into the same crate pair.
//!
//! Interface names carry their version
//! (`name_vN`); while Meddle interfaces are prototypes, a change edits the
//! version in place instead of making a new one.
//!
//! A `uses` declaration names the instance it calls in one of these ways:
//!
//! - `via device` followed by a chain of links, read from the device tree node
//!   of the component that uses it: each property of the current node holds
//!   the phandle of the next. The first link may instead be
//!   `compatible "string"`, the one enabled node with that compatible string,
//!   for providers no property leads to.
//! - `via component name`: the one loaded instance of the manifest component
//!   `name` that exports the interface, for a client tied to that component
//!   (its stack, its own protocol, a test of it).
//! - `via role name`: the providers the image list binds the role to
//!   (`role "name" { ... }`), for whatever the image chooses to provide it,
//!   such as a board's device. A generic component names its providers this
//!   way, never by a board's compatible string.
//! - `via every max N`: every loaded instance exporting the interface.
//! - `via binding`: the providers whoever starts the instance binds, such as
//!   the image list's `binding "interface" { ... }` in a program's entry. It
//!   is the only provider of its `uses`.
//!
//! Further providers follow `or`, tried in order: the first that finds a
//! loaded instance exporting the interface is the exporter. `device`,
//! `component`, `role`, `every`, `binding` and `or` are words only there.
//!
//! A call passes at most six argument words and answers with an outcome word
//! and five more words, so a function's results, and an exception's fields,
//! take at most five words together. A function with several results returns
//! them as a tuple, in declaration order; see `libmeddle-runtime` for the
//! encoding.

pub mod ast;
pub mod build;
pub mod check;
pub mod diagnostic;
pub mod emit;
pub mod lexer;
mod parser;

use {
    ast::{File, Interface, Uses},
    check::Checked,
    diagnostic::Diagnostic,
    std::{
        fs,
        path::{Path, PathBuf},
    },
};

pub use parser::parse;

/// Name of a component's file of `uses` declarations.
pub const IMPORTS_FILE: &str = "imports.if";

/// Diagnostics for one source file, with the source to render them against.
#[derive(Debug)]
pub struct Failure {
    pub path: PathBuf,
    pub source: String,
    pub diagnostics: Vec<Diagnostic>,
}

impl Failure {
    fn new(path: &Path, source: String, diagnostics: Vec<Diagnostic>) -> Self {
        Self {
            path: path.to_owned(),
            source,
            diagnostics,
        }
    }

    /// Every diagnostic rendered with its source excerpt.
    pub fn render(&self, color: bool) -> String {
        let path = self.path.display().to_string();
        if self.diagnostics.is_empty() {
            return format!("{path}: cannot read the file\n");
        }
        self.diagnostics
            .iter()
            .map(|diagnostic| diagnostic.render(&path, &self.source, color))
            .collect()
    }
}

/// The file `file_name` (an interface's `<name>.if`) in `directories`, if any.
///
/// # Errors
///
/// When two directories hold different files of that name: which one is meant
/// is never left to the order of the directories. Two paths to the same file
/// (a symbolic link) count once.
pub fn find_interface_file(
    file_name: impl AsRef<Path>,
    directories: &[PathBuf],
) -> Result<Option<PathBuf>, Failure> {
    let file_name = file_name.as_ref();
    let mut found: Option<(PathBuf, PathBuf)> = None;
    for candidate in directories
        .iter()
        .map(|directory| directory.join(file_name))
    {
        if !candidate.is_file() {
            continue;
        }
        let real = fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone());
        match &found {
            None => found = Some((candidate, real)),
            Some((_, first_real)) if *first_real == real => {}
            Some((first, _)) => {
                return Err(Failure::new(
                    &candidate,
                    String::new(),
                    vec![Diagnostic::error(
                        0..0,
                        format!(
                            "`{}` is also {}: a name must be unique in the include directories",
                            file_name.display(),
                            first.display()
                        ),
                    )],
                ));
            }
        }
    }
    Ok(found.map(|(path, _)| path))
}

/// A source file read from disk.
#[derive(Debug)]
pub struct SourceFile {
    pub path: PathBuf,
    pub source: String,
}

impl SourceFile {
    /// Read `path`.
    pub fn read(path: impl AsRef<Path>) -> Result<Self, Failure> {
        let path = path.as_ref();
        fs::read_to_string(path)
            .map(|source| Self {
                path: path.to_owned(),
                source,
            })
            .map_err(|error| {
                Failure::new(
                    path,
                    String::new(),
                    vec![Diagnostic::error(0..0, format!("cannot read: {error}"))],
                )
            })
    }

    /// The file name, for messages and generated headers.
    pub fn name(&self) -> String {
        self.path.file_name().map_or_else(
            || self.path.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        )
    }

    fn failure(&self, diagnostics: Vec<Diagnostic>) -> Failure {
        Failure::new(&self.path, self.source.clone(), diagnostics)
    }

    fn parse(&self) -> Result<File, Failure> {
        match parse(&self.source) {
            (Some(file), diagnostics) if diagnostics.is_empty() => Ok(file),
            (_, diagnostics) => Err(self.failure(diagnostics)),
        }
    }

    /// The one interface of an interface file, named after the file.
    pub fn interface(&self) -> Result<Interface, Failure> {
        let mut file = self.parse()?;
        let stem = self
            .path
            .file_stem()
            .map_or_default(|stem| stem.to_string_lossy().into_owned());
        let mut diagnostics: Vec<Diagnostic> = file
            .uses
            .iter()
            .map(|uses| {
                Diagnostic::error(
                    uses.interface.span.clone(),
                    format!("`uses` belongs in {IMPORTS_FILE}, not in an interface file"),
                )
            })
            .collect();
        if file.interfaces.len() != 1 {
            let span = file
                .interfaces
                .get(1)
                .map_or(0..0, |second| second.name.span.clone());
            diagnostics.push(Diagnostic::error(
                span,
                format!(
                    "an interface file holds exactly one interface, found {}",
                    file.interfaces.len()
                ),
            ));
        }
        if let Some(interface) = file.interfaces.first()
            && interface.name.text != stem
        {
            diagnostics.push(Diagnostic::error(
                interface.name.span.clone(),
                format!(
                    "interface `{}` must be in `{}.if`, not `{}`",
                    interface.name.text,
                    interface.name.text,
                    self.name()
                ),
            ));
        }
        if !diagnostics.is_empty() {
            return Err(self.failure(diagnostics));
        }
        Ok(file.interfaces.swap_remove(0))
    }

    /// Check the interface of an interface file and hand it to `use_checked`.
    /// The interfaces its `installs` clauses and qualified type names name are
    /// read from `include`, the directories to search for `<name>.if`, in
    /// order; none is searched unless the caller lists it.
    pub fn with_checked<Output>(
        &self,
        include: &[PathBuf],
        use_checked: impl FnOnce(&Checked<'_>) -> Output,
    ) -> Result<Output, Failure> {
        let interface = self.interface()?;
        let mut others = Vec::new();
        for name in check::linked_interfaces(&interface) {
            if let Some(path) = find_interface_file(format!("{name}.if"), include)? {
                others.push(Self::read(path)?.interface()?);
            }
        }
        let checked =
            check::check(&interface, &others).map_err(|diagnostics| self.failure(diagnostics))?;
        Ok(use_checked(&checked))
    }

    /// The `uses` declarations of an imports file, checked against the
    /// interface files found in `interface_directories`.
    pub fn imports(&self, interface_directories: &[PathBuf]) -> Result<Vec<Uses>, Failure> {
        let file = self.parse()?;
        let mut diagnostics: Vec<Diagnostic> = file
            .interfaces
            .iter()
            .map(|interface| {
                Diagnostic::error(
                    interface.name.span.clone(),
                    format!(
                        "interfaces belong in their own `{}.if`, not in {IMPORTS_FILE}",
                        interface.name.text
                    ),
                )
            })
            .collect();
        let mut interfaces = Vec::new();
        for uses in &file.uses {
            let file_name = format!("{}.if", uses.interface.text);
            if let Some(path) = find_interface_file(file_name, interface_directories)? {
                interfaces.push(SourceFile::read(&path)?.interface()?);
            }
        }
        let interface_references: Vec<&Interface> = interfaces.iter().collect();
        diagnostics.extend(check::check_uses(&file.uses, &interface_references));
        if diagnostics.is_empty() {
            Ok(file.uses)
        } else {
            Err(self.failure(diagnostics))
        }
    }
}

/// Whether `path` is a component's imports file.
pub fn is_imports_file(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name == IMPORTS_FILE)
}

/// The interface crate's module generated from the interface file `path`.
pub fn generate_interface(path: impl AsRef<Path>, include: &[PathBuf]) -> Result<String, Failure> {
    let file = SourceFile::read(path)?;
    file.with_checked(include, |checked| {
        emit::interface_module(checked, &file.name())
    })
}

/// The client crate's module generated from the interface file `path`, for
/// the interface crate `interface_crate`.
pub fn generate_client(
    path: impl AsRef<Path>,
    interface_crate: &str,
    include: &[PathBuf],
) -> Result<String, Failure> {
    let file = SourceFile::read(path)?;
    file.with_checked(include, |checked| {
        emit::client_module(checked, &file.name(), interface_crate)
    })
}

/// What an image builder needs to know about an interface file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InterfaceSummary {
    pub name: String,
    pub type_code: u64,
    /// Bytes of the data area each client shares with the exporter (zero: none)
    pub data_bytes: u64,
    /// Slots of the exporter's table reserved for each client's lent keys
    /// (zero: no function lends a key)
    pub placement_slots: u64,
    /// Whether the interface declares a channel, which may have no pages
    /// (COMPONENTS-57)
    pub has_channel: bool,
    /// Pages of the channel's queues, before its data pages (zero: none)
    pub channel_control_pages: u64,
    /// Data pages of the io-channel each client shares with the exporter
    /// after its control pages (zero: none)
    pub channel_pages: u64,
    /// Whether each client's key is badged with its device tree node
    /// (`badged by node;`)
    pub node_badged: bool,
    /// The interface's functions, in declaration order: a function's
    /// position is its index in import records
    pub functions: Vec<String>,
    /// Whether each function, by its position in `functions`, lends a key
    pub lends: Vec<bool>,
    /// The interface whose keys each function, by its position in `functions`,
    /// installs in the table it borrows
    pub installs: Vec<Option<String>>,
}

impl InterfaceSummary {
    /// The export name of the function at `index`.
    pub fn export_name(&self, index: usize) -> Option<String> {
        self.functions
            .get(index)
            .map(|function| check::export_name(&self.name, function))
    }
}

/// One step of a link chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkSummary {
    /// The node a property (of the client or of the previous step's node)
    /// names by phandle
    Property(String),
    /// The one enabled node with this `compatible` string
    Compatible(String),
    /// The parent node (of the client or of the previous step's node)
    Parent,
}

/// How an import finds its exporting instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderSummary {
    /// The steps linking the client node to the exporter, in order
    Device(Vec<LinkSummary>),
    /// The manifest component name
    Component(String),
    /// The role the image list binds to providers
    Role(String),
    /// Every loaded instance exporting the interface, at most this many
    Every(u64),
    /// The providers whoever starts the instance binds
    Binding,
}

/// The functions a component uses of one interface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportSummary {
    pub interface: InterfaceSummary,
    /// The providers to try, in order (at least one)
    pub providers: Vec<ProviderSummary>,
    /// Indices of the used functions in `interface.functions`
    pub functions: Vec<usize>,
}

/// Summarize the interface file `path`.
pub fn summarize_interface(
    path: impl AsRef<Path>,
    include: &[PathBuf],
) -> Result<InterfaceSummary, Failure> {
    SourceFile::read(path)?.with_checked(include, |checked| InterfaceSummary {
        name: checked.interface().name.text.clone(),
        type_code: checked.type_code(),
        data_bytes: checked.data_bytes(),
        placement_slots: checked.placement_slots(),
        has_channel: checked.has_channel(),
        channel_control_pages: checked.channel_control_pages(),
        channel_pages: checked.channel_pages(),
        node_badged: checked.interface().node_badged,
        functions: checked
            .interface()
            .methods
            .iter()
            .map(|method| method.name.text.clone())
            .collect(),
        lends: checked
            .interface()
            .methods
            .iter()
            .map(|method| !method.lends.is_empty())
            .collect(),
        installs: checked
            .interface()
            .methods
            .iter()
            .map(|method| method.installs.as_ref().map(|name| name.text.clone()))
            .collect(),
    })
}

/// Summarize the imports file `path`, finding the interfaces it uses in
/// `interface_directories`.
pub fn summarize_imports(
    path: impl AsRef<Path>,
    interface_directories: &[PathBuf],
) -> Result<Vec<ImportSummary>, Failure> {
    let uses = SourceFile::read(path)?.imports(interface_directories)?;
    uses.iter()
        .map(|declaration| {
            // `imports` checked that the file exists and names these functions.
            let file_name = format!("{}.if", declaration.interface.text);
            let path = find_interface_file(file_name, interface_directories)?.unwrap_or_default();
            let interface = summarize_interface(path, interface_directories)?;
            let functions = declaration
                .functions
                .iter()
                .filter_map(|function| {
                    interface
                        .functions
                        .iter()
                        .position(|name| *name == function.text)
                })
                .collect();
            Ok(ImportSummary {
                providers: declaration
                    .providers
                    .iter()
                    .map(|provider| match provider {
                        ast::Provider::Device(links) => ProviderSummary::Device(
                            links
                                .iter()
                                .map(|link| match link {
                                    ast::Link::Property(name) => {
                                        LinkSummary::Property(name.text.clone())
                                    }
                                    ast::Link::Compatible(name) => {
                                        LinkSummary::Compatible(name.text.clone())
                                    }
                                    ast::Link::Parent(_) => LinkSummary::Parent,
                                })
                                .collect(),
                        ),
                        ast::Provider::Component(name) => {
                            ProviderSummary::Component(name.text.clone())
                        }
                        ast::Provider::Role(name) => ProviderSummary::Role(name.text.clone()),
                        ast::Provider::Every { max, .. } => ProviderSummary::Every(*max),
                        ast::Provider::Binding { .. } => ProviderSummary::Binding,
                    })
                    .collect(),
                interface,
                functions,
            })
        })
        .collect()
}

/// The imports record (`libcomponent-metadata`) of the imports file `path`,
/// whose interfaces are found in `interface_directories`.
///
/// # Errors
///
/// As [`summarize_imports`].
pub fn describe_imports(
    path: impl AsRef<Path>,
    interface_directories: &[PathBuf],
) -> Result<Vec<u8>, Failure> {
    use libcomponent_metadata as metadata;
    let imports = summarize_imports(path, interface_directories)?
        .into_iter()
        .map(|summary| metadata::Import {
            interface: summary.interface.name.clone(),
            type_code: summary.interface.type_code,
            providers: summary
                .providers
                .iter()
                .map(|provider| match provider {
                    ProviderSummary::Device(links) => metadata::Provider::Device(
                        links
                            .iter()
                            .map(|link| match link {
                                LinkSummary::Property(name) => {
                                    metadata::Link::Property(name.clone())
                                }
                                LinkSummary::Compatible(name) => {
                                    metadata::Link::Compatible(name.clone())
                                }
                                LinkSummary::Parent => metadata::Link::Parent,
                            })
                            .collect(),
                    ),
                    ProviderSummary::Component(name) => metadata::Provider::Component(name.clone()),
                    ProviderSummary::Role(name) => metadata::Provider::Role(name.clone()),
                    ProviderSummary::Every(max) => metadata::Provider::Every(*max),
                    ProviderSummary::Binding => metadata::Provider::Binding,
                })
                .collect(),
            data_bytes: summary.interface.data_bytes,
            placement_slots: summary.interface.placement_slots,
            has_channel: summary.interface.has_channel,
            channel_control_pages: summary.interface.channel_control_pages,
            channel_pages: summary.interface.channel_pages,
            node_badged: summary.interface.node_badged,
            functions: summary
                .functions
                .iter()
                .map(|&index| metadata::ImportedFunction {
                    index: u64::try_from(index).unwrap_or(u64::MAX),
                    lends: summary.interface.lends.get(index).copied().unwrap_or(false),
                    export: summary.interface.export_name(index).unwrap_or_default(),
                })
                .collect(),
        })
        .collect();
    Ok(metadata::encode(&metadata::Description::Imports(imports)))
}

/// The interface files of a component's interface directory: every `.if`
/// file except [`IMPORTS_FILE`], sorted by name.
pub fn interface_files(directory: impl AsRef<Path>) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(directory).map_or_default(|entries| {
        entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension().is_some_and(|extension| extension == "if")
                    && !is_imports_file(path)
            })
            .collect()
    });
    files.sort();
    files
}

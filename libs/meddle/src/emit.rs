//! Rust code generated from a checked interface.
//!
//! [`interface_module`] is the interface crate's half: types, the trait a
//! component implements, call decoding and the export macro.
//! [`client_module`] is the client crate's half: typed functions that encode
//! a call, make it through the function's Invocation and decode the answer.
//! Both are a module named after the interface, to be included at the root
//! of their crate.

use {
    crate::{
        ast::{Field, Method, TypeKind, TypeReference},
        check::{Checked, Resolved, camel_case, export_name},
    },
    proc_macro2::{Ident, Literal, Span, TokenStream},
    quote::quote,
};

/// Where the generated code finds the runtime support crate.
const RUNTIME_CRATE: &str = "libmeddle_runtime";

fn ident(name: &str) -> Ident {
    Ident::new(name, Span::call_site())
}

fn camel_ident(name: &str) -> Ident {
    ident(&camel_case(name))
}

fn index_literal(index: usize) -> Literal {
    Literal::usize_unsuffixed(index)
}

fn word_literal(index: usize) -> Literal {
    Literal::u64_unsuffixed(u64::try_from(index).unwrap_or(u64::MAX))
}

/// The channel block's control pages as a struct (COMPONENTS-55): a
/// `libio-channel` `Channel` per queue, in declaration order, which both the
/// client and the exporter place at the channel's base. Nothing for an
/// interface without queues.
fn channel_queues(checked: &Checked<'_>) -> TokenStream {
    let Some(declaration) = &checked.interface().channel else {
        return TokenStream::new();
    };
    if declaration.queues.is_empty() {
        return TokenStream::new();
    }
    let fields = declaration.queues.iter().map(|queue| {
        let doc = docs(&queue.doc);
        let mode = format!(" Mode: `{}`.", queue.mode.keyword());
        let name = ident(&queue.name.text);
        let slots = ident(&format!("{}_SLOTS", queue.name.text.to_uppercase()));
        quote! {
            #doc
            #[doc = #mode]
            pub #name: __runtime::IoChannel<#slots>
        }
    });
    let names = declaration
        .queues
        .iter()
        .map(|queue| ident(&queue.name.text));
    let slot_constants = declaration.queues.iter().map(|queue| {
        let constant = ident(&format!("{}_SLOTS", queue.name.text.to_uppercase()));
        let doc = format!(" Slots of the `{}` queue.", queue.name.text);
        let slots = Literal::usize_unsuffixed(
            usize::try_from(crate::check::queue_slots(queue)).unwrap_or(usize::MAX),
        );
        quote! {
            #[doc = #doc]
            pub const #constant: usize = #slots;
        }
    });
    quote! {
        #( #slot_constants )*

        /// The channel's queues, in its control pages
        /// ([`CHANNEL_CONTROL_PAGES`]) at the channel's base.
        #[repr(C)]
        pub struct ChannelQueues {
            #( #fields, )*
        }

        const _: () = assert!(
            ::core::mem::size_of::<ChannelQueues>() as u64
                <= CHANNEL_CONTROL_PAGES * __runtime::PAGE_BYTES,
            "the queues fit their control pages"
        );

        impl ChannelQueues {
            #[must_use]
            pub const fn new() -> Self {
                Self {
                    #( #names: __runtime::IoChannel::new(), )*
                }
            }

            /// The queues in the control pages at `control`.
            ///
            /// # Safety
            ///
            /// `control` is the base of this interface's channel, mapped
            /// read/write for as long as the queues are used, which holds
            /// queues or zeroes.
            #[must_use]
            #[allow(
                clippy::undocumented_unsafe_blocks,
                reason = "SAFETY: forwarded caller contract; every field is atomic, so the peer's concurrent access is sound"
            )]
            pub unsafe fn at<'pages>(control: u64) -> &'pages Self {
                unsafe { &*(control as *const Self) }
            }
        }

        impl Default for ChannelQueues {
            fn default() -> Self {
                Self::new()
            }
        }
    }
}

/// `#[doc = "..."]` for each documentation line.
fn docs(lines: &[String]) -> TokenStream {
    let lines = lines.iter().map(|line| format!(" {line}"));
    quote! { #( #[doc = #lines] )* }
}

/// `&words` at offset zero, `&words[offset..]` elsewhere.
fn words_from(words: &TokenStream, offset: usize, mutable: bool) -> TokenStream {
    let mutability = if mutable { quote!(mut) } else { quote!() };
    if offset == 0 {
        quote! { &#mutability #words }
    } else {
        let offset = index_literal(offset);
        quote! { &#mutability #words[#offset..] }
    }
}

/// The local variable holding the result `name`; prefixed so it cannot clash
/// with the generated code's own locals (`words`, `outcome`, ...).
fn result_local(name: &Ident) -> Ident {
    ident(&format!("result_{name}"))
}

/// The pattern binding `results` to their locals: one name, or a tuple of
/// several in declaration order.
fn result_pattern(results: &[Field]) -> TokenStream {
    let locals: Vec<Ident> = results
        .iter()
        .map(|result| result_local(&ident(&result.name.text)))
        .collect();
    match locals.as_slice() {
        [only] => quote! { #only },
        several => quote! { ( #( #several ),* ) },
    }
}

/// Render generated items as formatted source.
fn render(source_name: &str, tokens: &TokenStream) -> String {
    let header = format!("// Generated by meddler from {source_name}. Do not edit.\n\n");
    match syn::parse2::<syn::File>(tokens.clone()) {
        Ok(file) => header + &prettyplease::unparse(&file),
        // Unparseable output is a generator bug; keep it readable for the
        // compiler error that follows.
        Err(_) => header + &tokens.to_string(),
    }
}

struct Emitter<'checked, 'interface> {
    checked: &'checked Checked<'interface>,
    runtime: TokenStream,
}

impl Emitter<'_, '_> {
    /// The Rust type of `ty`.
    fn rust_type(&self, ty: &TypeReference) -> TokenStream {
        let runtime = &self.runtime;
        if ty.reference {
            return quote! { #runtime::IoRec };
        }
        // A type of another interface generated into the same crate: its
        // module sits beside this one (COMPONENTS-41).
        if let Some(qualifier) = &ty.interface {
            let module = ident(&qualifier.text);
            let name = camel_ident(&ty.name.text);
            return quote! { super::#module::#name };
        }
        match self.checked.resolve(&ty.name.text) {
            Some(Resolved::Builtin(builtin)) => {
                let name = ident(builtin.rust_name());
                quote! { #name }
            }
            Some(Resolved::Defined(_)) | None => {
                let name = camel_ident(&ty.name.text);
                quote! { #name }
            }
        }
    }

    /// Statements storing `fields` (read through `access`) at word offsets
    /// from zero in `words`.
    fn store_fields(
        &self,
        fields: &[Field],
        words: &TokenStream,
        access: impl Fn(&Ident) -> TokenStream,
    ) -> TokenStream {
        let runtime = &self.runtime;
        let mut offset = 0;
        let mut statements = TokenStream::new();
        for field in fields {
            let name = ident(&field.name.text);
            let value = access(&name);
            let target = words_from(words, offset, true);
            statements.extend(quote! { #runtime::Words::store(#value, #target); });
            offset += self.checked.words_of(&field.ty);
        }
        statements
    }

    /// `name: Words::load(&words[offset..])?,` for each field.
    fn load_fields(&self, fields: &[Field], words: &TokenStream) -> TokenStream {
        let runtime = &self.runtime;
        let mut offset = 0;
        let mut initializers = TokenStream::new();
        for field in fields {
            let name = ident(&field.name.text);
            let source = words_from(words, offset, false);
            initializers.extend(quote! { #name: #runtime::Words::load(#source)?, });
            offset += self.checked.words_of(&field.ty);
        }
        initializers
    }

    fn type_definitions(&self) -> TokenStream {
        let runtime = &self.runtime;
        let mut items = TokenStream::new();
        for definition in &self.checked.interface().types {
            let doc = docs(&definition.doc);
            let name = camel_ident(&definition.name.text);
            match &definition.kind {
                TypeKind::Alias(target) => {
                    let target = self.rust_type(target);
                    items.extend(quote! { #doc pub type #name = #target; });
                }
                TypeKind::Enum(values) => {
                    let variants: Vec<Ident> = values
                        .iter()
                        .map(|value| camel_ident(&value.text))
                        .collect();
                    let indices = (0..values.len()).map(word_literal);
                    let load_indices = indices.clone();
                    items.extend(quote! {
                        #doc
                        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
                        pub enum #name { #( #variants ),* }

                        impl #runtime::Words for #name {
                            const COUNT: usize = 1;

                            fn store(&self, words: &mut [u64]) {
                                words[0] = match self { #( Self::#variants => #indices ),* };
                            }

                            fn load(words: &[u64]) -> Option<Self> {
                                match words[0] {
                                    #( #load_indices => Some(Self::#variants), )*
                                    _ => None,
                                }
                            }
                        }
                    });
                }
                TypeKind::Record(fields) => {
                    let field_docs = fields.iter().map(|field| docs(&field.doc));
                    let field_names = fields.iter().map(|field| ident(&field.name.text));
                    let field_types = fields.iter().map(|field| self.rust_type(&field.ty));
                    let count = index_literal(self.checked.words_of_fields(fields));
                    let words = quote!(words);
                    let (store, store_parameter) = if fields.is_empty() {
                        (TokenStream::new(), quote!(_))
                    } else {
                        (
                            self.store_fields(fields, &words, |field| quote! { &self.#field }),
                            words.clone(),
                        )
                    };
                    let load_parameter = if fields.is_empty() {
                        quote!(_)
                    } else {
                        words.clone()
                    };
                    let load = self.load_fields(fields, &words);
                    items.extend(quote! {
                        #doc
                        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
                        pub struct #name { #( #field_docs pub #field_names: #field_types, )* }

                        impl #runtime::Words for #name {
                            const COUNT: usize = #count;

                            fn store(&self, #store_parameter: &mut [u64]) { #store }

                            fn load(#load_parameter: &[u64]) -> Option<Self> {
                                Some(Self { #load })
                            }
                        }
                    });
                }
            }
        }
        items
    }

    /// The `Exception` enum, if the interface declares exceptions.
    fn exceptions(&self) -> TokenStream {
        let exceptions = &self.checked.interface().exceptions;
        if exceptions.is_empty() {
            return TokenStream::new();
        }
        let runtime = &self.runtime;
        let mut variants = TokenStream::new();
        let mut answers = TokenStream::new();
        let mut decodes = TokenStream::new();
        let words = quote!(words);
        for (index, exception) in exceptions.iter().enumerate() {
            let doc = docs(&exception.doc);
            let name = camel_ident(&exception.name.text);
            let index_word = word_literal(index);
            let outcome = word_literal(index + 1);
            let used = index_literal(self.checked.words_of_fields(&exception.fields));
            let fields_fit = quote! { #runtime::unused_words_are_zero(&words, #used) };
            if exception.fields.is_empty() {
                variants.extend(quote! { #doc #name, });
                answers.extend(quote! {
                    Self::#name => #runtime::exception(#index_word, [0; #runtime::RESULT_WORDS]),
                });
                decodes.extend(quote! { #outcome if #fields_fit => Some(Self::#name), });
            } else {
                let field_docs = exception.fields.iter().map(|field| docs(&field.doc));
                let field_names: Vec<Ident> = exception
                    .fields
                    .iter()
                    .map(|field| ident(&field.name.text))
                    .collect();
                let field_types = exception
                    .fields
                    .iter()
                    .map(|field| self.rust_type(&field.ty));
                let store =
                    self.store_fields(&exception.fields, &words, |field| quote! { &#field });
                let load = self.load_fields(&exception.fields, &words);
                variants.extend(
                    quote! { #doc #name { #( #field_docs #field_names: #field_types ),* }, },
                );
                answers.extend(quote! {
                    Self::#name { #( #field_names ),* } => {
                        let mut words = [0; #runtime::RESULT_WORDS];
                        #store
                        #runtime::exception(#index_word, words)
                    }
                });
                decodes.extend(quote! { #outcome if #fields_fit => Some(Self::#name { #load }), });
            }
        }
        quote! {
            /// The exceptions functions of this interface raise.
            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub enum Exception { #variants }

            impl Exception {
                /// The answer of a function raising this exception.
                #[doc(hidden)]
                pub fn answer(self) -> #runtime::PpcResult {
                    match self { #answers }
                }

                /// The exception a function answered with `outcome` and the
                /// field words `words`; `None` when they name none, or when
                /// words past its fields are nonzero.
                pub fn from_answer(
                    outcome: u64,
                    words: [u64; #runtime::RESULT_WORDS],
                ) -> Option<Self> {
                    match outcome {
                        #decodes
                        _ => None,
                    }
                }
            }
        }
    }

    /// The Rust type of `method`'s results: the one result, a tuple of
    /// several in declaration order, or `None` without results.
    fn result_value_type(&self, method: &Method) -> Option<TokenStream> {
        match method.results.as_slice() {
            [] => None,
            [only] => Some(self.rust_type(&only.ty)),
            several => {
                let types = several.iter().map(|result| self.rust_type(&result.ty));
                Some(quote! { ( #( #types ),* ) })
            }
        }
    }

    /// The Rust result type of `method`: its results (or `()`), in a
    /// `Result` when it raises exceptions.
    fn result_type(&self, method: &Method) -> Option<TokenStream> {
        let value = self.result_value_type(method);
        match (value, method.raises.is_empty()) {
            (None, true) => None,
            (Some(value), true) => Some(value),
            (value, false) => {
                let value = value.unwrap_or_else(|| quote!(()));
                Some(quote! { Result<#value, Exception> })
            }
        }
    }

    fn parameters(&self, method: &Method) -> Vec<TokenStream> {
        method
            .parameters
            .iter()
            .map(|parameter| {
                let name = ident(&parameter.name.text);
                let ty = self.rust_type(&parameter.ty);
                quote! { #name: #ty }
            })
            .collect()
    }

    /// `parameters`, preceded by the lent key (borrowed) of a lending
    /// function: the key travels outside the argument words, but the generated
    /// Rust passes it first.
    fn parameters_with_key(&self, method: &Method) -> Vec<TokenStream> {
        let runtime = &self.runtime;
        let lent = self.checked.lent_key(method).map(|(kind, name)| {
            let name = ident(&name.text);
            let ty = ident(kind.rust_name());
            quote! { #name: &#runtime::#ty }
        });
        lent.into_iter().chain(self.parameters(method)).collect()
    }

    fn component_trait(&self) -> TokenStream {
        let interface = self.checked.interface();
        let doc = docs(&interface.doc);
        let trait_name = camel_ident(&interface.name.text);
        // A badged interface passes each function the badge of the key it
        // was called through, before anything else.
        let badge_parameter = interface.badged.then(|| quote! { badge: u64 });
        let methods = interface.methods.iter().map(|method| {
            let doc = docs(&method.doc);
            let name = ident(&method.name.text);
            let parameters: Vec<TokenStream> = badge_parameter
                .iter()
                .cloned()
                .chain(self.parameters_with_key(method))
                .collect();
            let result = self.result_type(method).map(|result| quote! { -> #result });
            quote! { #doc fn #name( #( #parameters ),* ) #result; }
        });
        quote! {
            #doc
            ///
            /// A component implements this trait and exports it with the
            /// interface crate's export macro.
            pub trait #trait_name {
                /// Runs first in every call, before the arguments are decoded;
                /// `badge` is the badge of the Invocation key the caller used (zero
                /// for an unbadged one). Set up what the component needs to answer,
                /// such as its
                /// `Thread.Return` key.
                fn enter(_badge: u64) {}

                #( #methods )*
            }
        }
    }

    /// `__dispatch_<method>`: decode the arguments, call the implementation,
    /// encode its answer.
    fn dispatchers(&self) -> TokenStream {
        let runtime = &self.runtime;
        let trait_name = camel_ident(&self.checked.interface().name.text);
        let mut items = TokenStream::new();
        for method in &self.checked.interface().methods {
            let name = ident(&method.name.text);
            let dispatcher = ident(&format!("__dispatch_{}", method.name.text));
            let used = index_literal(self.checked.words_of_fields(&method.parameters));
            let arguments = quote!(arguments);
            let mut offset = 0;
            let mut decode = TokenStream::new();
            for parameter in &method.parameters {
                let parameter_name = ident(&parameter.name.text);
                let ty = self.rust_type(&parameter.ty);
                let source = words_from(&arguments, offset, false);
                decode.extend(quote! {
                    let Some(#parameter_name) = <#ty as #runtime::Words>::load(#source) else {
                        return #runtime::malformed();
                    };
                });
                offset += self.checked.words_of(&parameter.ty);
            }
            let parameter_names = method
                .parameters
                .iter()
                .map(|parameter| ident(&parameter.name.text));
            let lent = self.checked.lent_key(method);
            let (lent_parameter, lent_binding, lent_argument) = match lent {
                Some((kind, lent_name)) => {
                    let lent_name = ident(&lent_name.text);
                    let ty = ident(kind.rust_name());
                    (
                        quote! { lent: #runtime::RawKey, },
                        quote! { let #lent_name = #runtime::#ty::from_key(lent); },
                        Some(quote! { &#lent_name }),
                    )
                }
                None => (TokenStream::new(), TokenStream::new(), None),
            };
            let badge_argument = self.checked.interface().badged.then(|| quote! { badge });
            let call_arguments: Vec<TokenStream> = badge_argument
                .into_iter()
                .chain(lent_argument)
                .chain(parameter_names.map(|parameter| quote! { #parameter }))
                .collect();
            let call = quote! { Implementation::#name( #( #call_arguments ),* ) };
            let results = result_pattern(&method.results);
            let store = self.store_fields(&method.results, &quote!(words), |result| {
                let local = result_local(result);
                quote! { &#local }
            });
            let answer_value = quote! {
                let mut words = [0; #runtime::RESULT_WORDS];
                #store
                #runtime::ok(words)
            };
            let answer = match (method.results.is_empty(), method.raises.is_empty()) {
                (true, true) => quote! { #call; #runtime::ok([0; #runtime::RESULT_WORDS]) },
                (false, true) => quote! { let #results = #call; #answer_value },
                (true, false) => quote! {
                    match #call {
                        Ok(()) => #runtime::ok([0; #runtime::RESULT_WORDS]),
                        Err(exception) => exception.answer(),
                    }
                },
                (false, false) => quote! {
                    match #call {
                        Ok(#results) => { #answer_value }
                        Err(exception) => exception.answer(),
                    }
                },
            };
            items.extend(quote! {
                #[doc(hidden)]
                pub fn #dispatcher<Implementation: #trait_name>(
                    badge: u64,
                    #lent_parameter
                    arguments: [u64; #runtime::ARGUMENT_WORDS],
                ) -> #runtime::PpcResult {
                    Implementation::enter(badge);
                    #lent_binding
                    if !#runtime::unused_words_are_zero(&arguments, #used) {
                        return #runtime::malformed();
                    }
                    #decode
                    #answer
                }
            });
        }
        items
    }

    fn export_macro(&self) -> TokenStream {
        let interface = self.checked.interface();
        let module = ident(&interface.name.text);
        let macro_name = ident(&format!("{}_export", interface.name.text));
        let trait_name = camel_ident(&interface.name.text);
        let doc = format!(
            " Export every function of `{}`, implemented by the given type of \
             [`{module}::{trait_name}`], as a PPC entry named `{}_<function>`.",
            interface.name.text, interface.name.text
        );
        let entries = interface.methods.iter().map(|method| {
            let dispatcher = ident(&format!("__dispatch_{}", method.name.text));
            let entry = ident(&export_name(&interface.name.text, &method.name.text));
            let export = if method.lends.is_empty() {
                ident("export_function")
            } else {
                ident("export_function_with_key")
            };
            let body = ident(&format!(
                "__body_{}",
                export_name(&interface.name.text, &method.name.text)
            ));
            quote! {
                $crate::#module::__runtime::#export!(
                    #entry,
                    #body,
                    $crate::#module::#dispatcher::<$implementation>
                );
            }
        });
        let entry_names: Vec<Ident> = interface
            .methods
            .iter()
            .map(|method| ident(&export_name(&interface.name.text, &method.name.text)))
            .collect();
        let entries_function = ident(&format!("{}_entries", interface.name.text));
        let function_count = Literal::usize_unsuffixed(entry_names.len());
        // The exported interface's description record, encoded here on the host.
        let record = libcomponent_metadata::encode(&libcomponent_metadata::Description::Export(
            libcomponent_metadata::ExportedInterface {
                name: interface.name.text.clone(),
                type_code: self.checked.type_code(),
            },
        ));
        let record_length = Literal::usize_unsuffixed(record.len());
        let record_bytes = Literal::byte_string(&record);
        let record_static = ident(&format!(
            "__VESPER_EXPORTED_{}",
            interface.name.text.to_uppercase()
        ));
        let section = libcomponent_metadata::DESCRIPTION_SECTION;
        let entries_doc = format!(
            " The entry addresses of the functions of `{}` this component exports, in \
             declaration order: what an exporter creates the interface's Invocation keys from.",
            interface.name.text
        );
        quote! {
            #[doc = #doc]
            #[macro_export]
            macro_rules! #macro_name {
                ($implementation:ty) => {
                    #( #entries )*

                    // The component's description of this exported interface.
                    #[cfg_attr(target_os = "vesper", unsafe(link_section = #section))]
                    #[used]
                    static #record_static: [u8; #record_length] = *#record_bytes;

                    #[doc = #entries_doc]
                    #[allow(dead_code)]
                    pub fn #entries_function() -> [u64; #function_count] {
                        [ #( #entry_names as usize as u64 ),* ]
                    }
                };
            }
        }
    }

    fn client(&self, interface_crate: &str) -> TokenStream {
        let runtime = &self.runtime;
        let interface = self.checked.interface();
        let module = ident(&interface.name.text);
        let interface_crate = ident(interface_crate);
        let has_exceptions = !interface.exceptions.is_empty();
        let mut reexports: Vec<Ident> = vec![
            ident("TYPE_CODE"),
            ident("DATA_BYTES"),
            ident("PLACEMENT_SLOTS"),
            ident("CHANNEL_PAGES"),
            ident("CHANNEL_CONTROL_PAGES"),
            ident("FUNCTION_COUNT"),
        ];
        if let Some(declaration) = &interface.channel
            && !declaration.queues.is_empty()
        {
            reexports.push(ident("ChannelQueues"));
            reexports.extend(
                declaration
                    .queues
                    .iter()
                    .map(|queue| ident(&format!("{}_SLOTS", queue.name.text.to_uppercase()))),
            );
        }
        reexports.extend(
            interface
                .types
                .iter()
                .map(|definition| camel_ident(&definition.name.text)),
        );
        if has_exceptions {
            reexports.push(ident("Exception"));
        }
        let exception_variant = has_exceptions.then(|| {
            quote! {
                /// The function raised an exception.
                Exception(Exception),
            }
        });
        let binding_fields = interface.methods.iter().map(|method| {
            let doc = docs(&method.doc);
            let name = ident(&method.name.text);
            quote! { #doc pub #name: Option<#runtime::Binding>, }
        });
        let functions = interface
            .methods
            .iter()
            .map(|method| self.client_function(method));
        let assignments = interface.methods.iter().enumerate().map(|(index, method)| {
            let name = ident(&method.name.text);
            let index = word_literal(index);
            quote! { #index => bindings.#name = Some(record.binding()), }
        });
        let installed_fields: Vec<Ident> = interface
            .methods
            .iter()
            .map(|method| ident(&method.name.text))
            .collect();
        let installed_names: Vec<Ident> = (0..interface.methods.len())
            .map(|index| ident(&format!("key_{index}")))
            .collect();
        let interface_doc = docs(&interface.doc);
        quote! {
            #interface_doc
            pub mod #module {
                #[doc(hidden)]
                pub use ::#interface_crate::#module::__runtime;
                pub use ::#interface_crate::#module::{ #( #reexports ),* };

                /// The functions this client may call. A function without a
                /// binding was not granted to it.
                #[derive(Default)]
                #[allow(clippy::struct_field_names)]
                pub struct Bindings {
                    #( #binding_fields )*
                    /// The data area shared with the exporter, if the interface has one.
                    pub data_area: Option<#runtime::DataArea>,
                    /// The io-channel shared with the exporter, if the interface has one.
                    pub channel: Option<#runtime::ChannelArea>,
                }

                impl Bindings {
                    /// The bindings `imports` grant for this interface
                    /// version, from the client's init record.
                    pub fn from_imports(imports: &[#runtime::ImportRecord]) -> Self {
                        Self::from_imports_nth(imports, 0)
                    }

                    /// How many instances of this interface `imports` link: one
                    /// for an import of one provider (zero when none was linked),
                    /// each exporter for an import `via every`.
                    pub fn instances(imports: &[#runtime::ImportRecord]) -> usize {
                        #runtime::instance_count(imports, TYPE_CODE)
                    }

                    /// The bindings of instance `n` (below [`Self::instances`]) of an
                    /// import `via every`: each exporter in the order Kickstart
                    /// loaded them. Instance 0 is what [`Self::from_imports`] gives.
                    #[allow(clippy::single_match, reason = "one arm per function, and an interface may have one")]
                    pub fn from_imports_nth(imports: &[#runtime::ImportRecord], n: usize) -> Self {
                        let mut bindings = Self::default();
                        for record in #runtime::nth_instance(imports, TYPE_CODE, n) {
                            if record.area_len != 0 {
                                bindings.data_area = record.data_area();
                            }
                            if record.channel_base != 0 {
                                bindings.channel =
                                    record.channel(CHANNEL_CONTROL_PAGES, CHANNEL_PAGES);
                            }
                            match record.function {
                                #( #assignments )*
                                _ => {}
                            }
                        }
                        bindings
                    }

                    /// The bindings for the keys an exporter installed for this
                    /// interface (`installs`): `keys[index]` is the wire key of
                    /// the function at declaration index `index`. Calls reference
                    /// bytes in `data_area`. `None` when `keys` is not one per function.
                    pub fn from_installed(
                        keys: &[u64],
                        data_area: Option<#runtime::DataArea>,
                    ) -> Option<Self> {
                        let [ #( #installed_names ),* ] = *keys else {
                            return None;
                        };
                        let binding = |wire: u64| {
                            Some(#runtime::Binding::new(
                                #runtime::InvocationKey::from_key(#runtime::RawKey::from_wire(wire)),
                            ))
                        };
                        Some(Self {
                            #( #installed_fields: binding(#installed_names), )*
                            data_area,
                            channel: None,
                        })
                    }
                }

                /// Why a call did not return a result.
                #[derive(Clone, Copy, Debug, PartialEq, Eq)]
                pub enum Error {
                    #exception_variant
                    /// This client holds no Invocation for the function.
                    NotGranted,
                    /// The component could not decode the arguments.
                    Malformed,
                    /// The component answered with words this interface does not define.
                    UnexpectedAnswer { outcome: u64, words: [u64; #runtime::RESULT_WORDS] },
                    /// `Invocation.Call` failed: its status and two detail words.
                    Call { status: u64, detail: [u64; 2] },
                }

                fn call_error(error: #runtime::CapError) -> Error {
                    let (status, detail1, detail2) = error.code();
                    Error::Call { status, detail: [detail1, detail2] }
                }

                /// Typed calls to the functions of this interface.
                pub struct Client {
                    bindings: Bindings,
                }

                impl Client {
                    /// A client calling through `bindings`.
                    pub const fn new(bindings: Bindings) -> Self {
                        Self { bindings }
                    }

                    /// The data area shared with the exporter, if the interface has
                    /// one: references passed to its functions point into it.
                    pub const fn data_area(&self) -> Option<#runtime::DataArea> {
                        self.bindings.data_area
                    }

                    /// The io-channel shared with the exporter, if the interface has
                    /// one.
                    pub const fn channel(&self) -> Option<#runtime::ChannelArea> {
                        self.bindings.channel
                    }

                    #( #functions )*
                }
            }
        }
    }

    fn client_function(&self, method: &Method) -> TokenStream {
        let runtime = &self.runtime;
        let doc = docs(&method.doc);
        let name = ident(&method.name.text);
        let parameters = self.parameters_with_key(method);
        let return_value = self.result_value_type(method).unwrap_or_else(|| quote!(()));
        let arguments = quote!(arguments);
        let store = self.store_fields(&method.parameters, &arguments, |field| quote! { &#field });
        let declare_arguments = if method.parameters.is_empty() {
            quote! { let arguments = [0; #runtime::ARGUMENT_WORDS]; }
        } else {
            quote! { let mut arguments = [0; #runtime::ARGUMENT_WORDS]; #store }
        };
        // Each result loads from its words; words past the results must be
        // zero, as the exporter's answer leaves them.
        let mut offset = 0;
        let mut load_results = TokenStream::new();
        for result in &method.results {
            let local = result_local(&ident(&result.name.text));
            let ty = self.rust_type(&result.ty);
            let source = words_from(&quote!(words), offset, false);
            load_results.extend(quote! {
                let Some(#local) = <#ty as #runtime::Words>::load(#source) else {
                    return Err(Error::UnexpectedAnswer { outcome, words });
                };
            });
            offset += self.checked.words_of(&result.ty);
        }
        let used = index_literal(offset);
        let results = result_pattern(&method.results);
        let success = quote! {
            #runtime::OUTCOME_OK if #runtime::unused_words_are_zero(&words, #used) => {
                #load_results
                Ok(#results)
            }
        };
        // A lending function lends its key through `CallWithKey`; the key is
        // not one of the argument words.
        let call = match self.checked.lent_key(method) {
            Some((_, lent)) => {
                let lent = ident(&lent.text);
                quote! { binding.call_with_key(#lent.raw(), arguments) }
            }
            None => quote! { binding.call(arguments) },
        };
        let other = if method.raises.is_empty() {
            quote! { _ => Err(Error::UnexpectedAnswer { outcome, words }), }
        } else {
            let patterns: Vec<TokenStream> = method
                .raises
                .iter()
                .map(|raised| {
                    let variant = camel_ident(&raised.text);
                    let has_fields =
                        self.checked
                            .exception_index(&raised.text)
                            .is_some_and(|index| {
                                !self.checked.interface().exceptions[index].fields.is_empty()
                            });
                    if has_fields {
                        quote! { Exception::#variant { .. } }
                    } else {
                        quote! { Exception::#variant }
                    }
                })
                .collect();
            // A single alternative takes no parentheses.
            let raised = if let [only] = patterns.as_slice() {
                only.clone()
            } else {
                quote! { ( #( #patterns )|* ) }
            };
            quote! {
                _ => Err(match Exception::from_answer(outcome, words) {
                    Some(exception @ #raised) => Error::Exception(exception),
                    _ => Error::UnexpectedAnswer { outcome, words },
                }),
            }
        };
        // `self` counts as an argument for clippy; an interface can take up to
        // six words plus a lent key and an install slot.
        let many_arguments = (parameters.len() >= 7).then(|| {
            quote! {
                #[allow(clippy::too_many_arguments, reason = "the interface defines the arguments")]
            }
        });
        quote! {
            #doc
            #many_arguments
            pub fn #name(&self, #( #parameters ),*) -> Result<#return_value, Error> {
                let binding = self.bindings.#name.as_ref().ok_or(Error::NotGranted)?;
                #declare_arguments
                let (outcome, words) = #call.map_err(call_error)?;
                match outcome {
                    #success
                    #runtime::OUTCOME_MALFORMED => Err(Error::Malformed),
                    #other
                }
            }
        }
    }
}

/// The interface crate's module for `checked`, read from `source_name`.
pub fn interface_module(checked: &Checked<'_>, source_name: &str) -> String {
    let runtime_crate = ident(RUNTIME_CRATE);
    let emitter = Emitter {
        checked,
        runtime: quote!(__runtime),
    };
    let interface = checked.interface();
    let module = ident(&interface.name.text);
    let doc = docs(&interface.doc);
    let type_code: TokenStream = format!("0x{:016x}", checked.type_code())
        .parse()
        .unwrap_or_else(|_| quote!(0));
    let data_bytes = Literal::u64_unsuffixed(checked.data_bytes());
    let placement_slots = Literal::u64_unsuffixed(checked.placement_slots());
    let channel_pages = Literal::u64_unsuffixed(checked.channel_pages());
    let channel_control_pages = Literal::u64_unsuffixed(checked.channel_control_pages());
    let channel_queues = channel_queues(checked);
    let function_count = Literal::usize_unsuffixed(interface.methods.len());
    let types = emitter.type_definitions();
    let exceptions = emitter.exceptions();
    let component_trait = emitter.component_trait();
    let dispatchers = emitter.dispatchers();
    let export_macro = emitter.export_macro();
    render(
        source_name,
        &quote! {
            #doc
            pub mod #module {
                #[doc(hidden)]
                pub use ::#runtime_crate as __runtime;

                /// Fingerprint of this interface version.
                pub const TYPE_CODE: u64 = #type_code;

                /// Bytes of the data area each client shares with the exporter
                /// (zero: the interface passes no references).
                pub const DATA_BYTES: u64 = #data_bytes;

                /// Data pages of the io-channel each client shares with the exporter,
                /// after its control pages (zero: no channel, or one without queues).
                pub const CHANNEL_PAGES: u64 = #channel_pages;

                /// Pages of the io-channel's queues, before its data pages (zero: no
                /// channel, or one without queues).
                pub const CHANNEL_CONTROL_PAGES: u64 = #channel_control_pages;

                /// Slots of the exporter's table each client gets for the keys
                /// its functions lend (zero: no function lends a key).
                pub const PLACEMENT_SLOTS: u64 = #placement_slots;

                /// Functions of this interface, and so keys an exporter installs
                /// for it.
                pub const FUNCTION_COUNT: usize = #function_count;

                #channel_queues
                #types
                #exceptions
                #component_trait
                #dispatchers
            }

            #export_macro
        },
    )
}

/// The client crate's module for `checked`, read from `source_name`, whose
/// interface crate is called `interface_crate`.
pub fn client_module(checked: &Checked<'_>, source_name: &str, interface_crate: &str) -> String {
    let emitter = Emitter {
        checked,
        runtime: quote!(__runtime),
    };
    render(source_name, &emitter.client(interface_crate))
}

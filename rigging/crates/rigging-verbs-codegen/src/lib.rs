//! What a `#[derive(Verb)]` generates: a native verb's declaration from its parameter struct. A
//! service's own derive calls [`expand`] with its [`Terms`], the keys it adds to `#[verb(...)]`;
//! `rigging-verbs-derive` is the derive of a service with none.
//!
//! The type carries `#[verb(name = "...", subject = "...", effect = "...")]`, optionally with
//! `invocation`, `idempotent`, `set`, `result = "kind"` and the service's own keys; each named
//! field is a parameter, described by its doc comment, typed by its Rust type through `Param`, and
//! refined by `#[param(text)]`, `#[param(options("a", "b"))]`, `#[param(subject = "kind")]` and
//! `#[param(default = "...")]`. `was("name", SINCE)` on either gives it a name it had before, and the
//! constant that says which versions brought the present one. A kind is an address kind's token, any publisher's, so one that
//! cannot be a kind does not compile.
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Data, DeriveInput, Fields, LitStr, ext::IdentExt, meta::ParseNestedMeta};

/// The keys a service adds to `#[verb(...)]`, and what it makes of them.
pub trait Terms {
    /// The keys, as the error on an unknown one ends its list of those accepted.
    const KEYS: &'static str;

    /// The path generated code reaches `rigging_verbs_serve` by, in any crate deriving a verb.
    fn root(&self) -> TokenStream;

    /// Reads `meta` when its key is one of the service's own; `Ok(false)` when it is not.
    fn read(&mut self, meta: &ParseNestedMeta<'_>) -> syn::Result<bool>;

    /// The service serving the verb, a type.
    fn service(&self, verb: &DeriveInput) -> syn::Result<TokenStream>;

    /// The verb's terms, an expression of the service's `Terms` type.
    fn terms(&self) -> TokenStream;
}

struct VerbAttrs {
    name: LitStr,
    subject: LitStr,
    effect: TokenStream,
    invocation: bool,
    idempotent: bool,
    set: bool,
    result: Option<LitStr>,
    was: Vec<TokenStream>,
}

/// `was("name", SINCE)`, or `was(CONST)` of a `Was` that a caller of the verb also reads.
fn was(meta: &ParseNestedMeta<'_>, root: &TokenStream) -> syn::Result<TokenStream> {
    let content;
    syn::parenthesized!(content in meta.input);
    if !content.peek(LitStr) {
        let declared = content.parse::<syn::Path>()?;
        return Ok(quote!(#declared));
    }
    let name = content.parse::<LitStr>()?;
    content.parse::<syn::Token![,]>()?;
    let since = content.parse::<syn::Path>()?;
    Ok(quote!(#root::Was { name: #name, since: #since }))
}

fn verb_attrs<T: Terms>(input: &DeriveInput, terms: &mut T) -> syn::Result<VerbAttrs> {
    let mut attrs = input.attrs.iter().filter(|attr| attr.path().is_ident("verb"));
    let attr = attrs
        .next()
        .ok_or_else(|| syn::Error::new_spanned(&input.ident, "a verb needs #[verb(name = ..., subject = ..., effect = ...)]"))?;
    if let Some(extra) = attrs.next() {
        return Err(syn::Error::new_spanned(extra, "declare a verb in one #[verb(...)]"));
    }
    let (mut name, mut subject, mut effect, mut invocation, mut idempotent, mut set, mut result) =
        (None, None, None, false, false, false, None);
    let mut former = Vec::new();
    let root = terms.root();
    attr.parse_nested_meta(|meta| {
        if meta.path.is_ident("name") {
            name = Some(meta.value()?.parse::<LitStr>()?);
        } else if meta.path.is_ident("subject") {
            subject = Some(meta.value()?.parse::<LitStr>()?);
        } else if meta.path.is_ident("effect") {
            let value = meta.value()?.parse::<LitStr>()?;
            effect = Some(match value.value().as_str() {
                "read" => quote!(#root::VerbEffect::Read),
                "write" => quote!(#root::VerbEffect::Write),
                "destructive" => quote!(#root::VerbEffect::Destructive),
                _ => return Err(syn::Error::new_spanned(value, "effect is read, write or destructive")),
            });
        } else if meta.path.is_ident("invocation") {
            invocation = true;
        } else if meta.path.is_ident("idempotent") {
            idempotent = true;
        } else if meta.path.is_ident("set") {
            set = true;
        } else if meta.path.is_ident("result") {
            result = Some(meta.value()?.parse::<LitStr>()?);
        } else if meta.path.is_ident("was") {
            former.push(was(&meta, &root)?);
        } else if !terms.read(&meta)? {
            return Err(meta.error(format!("#[verb] accepts name, was, subject, effect, invocation, idempotent, set, result, {}", T::KEYS)));
        }
        Ok(())
    })?;
    let missing = |what| syn::Error::new_spanned(attr, format!("#[verb] needs {what}"));
    let (name, subject) = (name.ok_or_else(|| missing("name"))?, subject.ok_or_else(|| missing("subject"))?);
    // A create verb on a parent is named for the kind it creates (`convoy.start` on a project).
    let named_for = |kind: &str| name.value().strip_prefix(kind).is_some_and(|rest| rest.len() > 1 && rest.starts_with('.'));
    if !named_for(&subject.value()) && !result.as_ref().is_some_and(|result| named_for(&result.value())) {
        return Err(syn::Error::new_spanned(
            &name,
            "a verb's name is `<subject kind>.<verb>`, or `<result kind>.<verb>` for a create verb",
        ));
    }
    Ok(VerbAttrs { name, subject, effect: effect.ok_or_else(|| missing("effect"))?, invocation, idempotent, set, result, was: former })
}

fn param(field: &syn::Field, root: &TokenStream) -> syn::Result<TokenStream> {
    let name = field.ident.as_ref().expect("named field").unraw().to_string();
    let ty = &field.ty;
    let mut former = Vec::new();
    let (mut text, mut options, mut subject, mut default) = (false, Vec::<LitStr>::new(), None::<LitStr>, None::<LitStr>);
    for attr in field.attrs.iter().filter(|attr| attr.path().is_ident("param")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("text") {
                text = true;
            } else if meta.path.is_ident("options") {
                let content;
                syn::parenthesized!(content in meta.input);
                options = content.parse_terminated(|input| input.parse::<LitStr>(), syn::Token![,])?.into_iter().collect();
            } else if meta.path.is_ident("subject") {
                subject = Some(meta.value()?.parse()?);
            } else if meta.path.is_ident("default") {
                default = Some(meta.value()?.parse()?);
            } else if meta.path.is_ident("was") {
                former.push(was(&meta, root)?);
            } else {
                return Err(meta.error("#[param] accepts text, options, subject, default and was"));
            }
            Ok(())
        })?;
    }
    if [text, !options.is_empty(), subject.is_some()].into_iter().filter(|set| *set).count() > 1 {
        return Err(syn::Error::new_spanned(field, "a parameter is text, an enum or a subject, not several"));
    }
    let declared = quote!(<#ty as #root::Param>::TYPE);
    let ty_tokens = if text {
        quote!({
            const _: () = assert!(matches!(#declared, #root::ParamType::Str), "#[param(text)] is for String fields");
            #root::ParamType::Text
        })
    } else if !options.is_empty() {
        quote!({
            const _: () = assert!(matches!(#declared, #root::ParamType::Str), "#[param(options(...))] is for String fields");
            #root::ParamType::Enum
        })
    } else if let Some(kind) = &subject {
        let kind = kind_path(kind, root);
        quote!(#root::ParamType::Subject(#kind))
    } else {
        declared
    };
    // An address is no `Param`: a subject parameter is required unless it is an `Option`.
    let required = match &subject {
        Some(_) => {
            let required = !matches!(ty, syn::Type::Path(path) if path.path.segments.last().is_some_and(|last| last.ident == "Option"));
            quote!(#required)
        }
        None => quote!(<#ty as #root::Param>::REQUIRED),
    };
    let default = match &default {
        Some(default) => quote!(::core::option::Option::Some(#default)),
        None => quote!(::core::option::Option::None),
    };
    let help = match doc(field) {
        Some(help) => quote!(::core::option::Option::Some(#help)),
        None => quote!(::core::option::Option::None),
    };
    Ok(quote!(#root::ParamDeclaration {
        name: #name,
        was: &[#(#former),*],
        help: #help,
        ty: #ty_tokens,
        required: #required,
        default: #default,
        options: ::std::vec![#(#options),*],
    }))
}

/// `field`'s doc comment, its lines joined and its paragraphs kept.
fn doc(field: &syn::Field) -> Option<String> {
    let lines = field.attrs.iter().filter(|attr| attr.path().is_ident("doc")).filter_map(|attr| match &attr.meta {
        syn::Meta::NameValue(syn::MetaNameValue { value: syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(text), .. }), .. }) => {
            Some(text.value().trim().to_owned())
        }
        _ => None,
    });
    let text = lines.collect::<Vec<_>>();
    let paragraphs = text.split(String::is_empty).map(|lines| lines.join(" ")).filter(|paragraph| !paragraph.is_empty());
    Some(paragraphs.collect::<Vec<_>>().join("\n")).filter(|text| !text.is_empty())
}

/// The `Verb` implementation of `input`, a parameter struct, under its service's `terms`.
pub fn expand<T: Terms>(input: &DeriveInput, mut terms: T) -> syn::Result<TokenStream> {
    let attrs = verb_attrs(input, &mut terms)?;
    let root = terms.root();
    let params = match &input.data {
        Data::Struct(data) => match &data.fields {
            Fields::Named(fields) => fields.named.iter().map(|field| param(field, &root)).collect::<syn::Result<Vec<_>>>()?,
            Fields::Unit => Vec::new(),
            Fields::Unnamed(fields) => return Err(syn::Error::new_spanned(fields, "a verb's parameters are named fields")),
        },
        _ => return Err(syn::Error::new_spanned(&input.ident, "a verb's parameters are a struct")),
    };
    let ident = &input.ident;
    let (implementation, ty, clause) = input.generics.split_for_impl();
    let VerbAttrs { name, subject, effect, invocation, idempotent, set, result, was } = attrs;
    let (service, terms) = (terms.service(input)?, terms.terms());
    let subject = kind_path(&subject, &root);
    let result = match result {
        Some(kind) => {
            let kind = kind_path(&kind, &root);
            quote!(::core::option::Option::Some(#kind))
        }
        None => quote!(::core::option::Option::None),
    };
    Ok(quote! {
        impl #implementation #root::Verb for #ident #ty #clause {
            type Service = #service;

            fn declaration() -> #root::VerbDeclaration<<#service as #root::Service>::Terms> {
                #root::VerbDeclaration {
                    name: #name,
                    was: &[#(#was),*],
                    subject: #subject,
                    effect: #effect,
                    invocation: #invocation,
                    idempotent: #idempotent,
                    set: #set,
                    result: #result,
                    terms: #terms,
                    params: ::std::vec![#(#params),*],
                }
            }
        }
    })
}

/// The open kind `kind` spells, checked when the verb compiles.
fn kind_path(kind: &LitStr, root: &TokenStream) -> TokenStream {
    quote!(const { #root::Kind::new(#kind) })
}

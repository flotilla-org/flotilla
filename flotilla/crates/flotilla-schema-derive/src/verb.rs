//! `#[derive(Verb)]`: a native verb's declaration from its parameter struct (#4197).
//!
//! The type carries `#[verb(name = "...", subject = "...", effect = "...")]`, optionally with
//! `invocation`, `idempotent`, `set`, `result = "kind"`, `crew(own, started, project, supervised)`,
//! the ways a crew caller may reach the verb's subjects (#4967), `crew_only`, a verb only a crew runs, and `here`, a verb run where the
//! caller connects rather than at its subject's home (#4967), `own_session`, a verb on the session that calls
//! it, and `outside = "verb"`, the verb a session flotilla did not start runs instead (#5459); each
//! named field is a parameter, described by its doc comment, typed by its Rust type through `Param`,
//! and refined by
//! `#[param(text)]`, `#[param(options("a", "b"))]`, `#[param(subject = "kind")]` and
//! `#[param(default = "...")]`. A kind names its `flotilla_verbs::Kind` variant in snake case,
//! so a kind that is none does not compile.
use proc_macro2::TokenStream;
use quote::quote;
use syn::{ext::IdentExt, Data, DeriveInput, Fields, Ident, LitStr};

struct VerbAttrs {
    name: LitStr,
    subject: LitStr,
    effect: TokenStream,
    invocation: bool,
    idempotent: bool,
    set: bool,
    result: Option<LitStr>,
    crew: Vec<TokenStream>,
    crew_only: bool,
    here: bool,
    own_session: bool,
    outside: Option<LitStr>,
}

fn verb_attrs(input: &DeriveInput) -> syn::Result<VerbAttrs> {
    let mut attrs = input.attrs.iter().filter(|attr| attr.path().is_ident("verb"));
    let attr = attrs
        .next()
        .ok_or_else(|| syn::Error::new_spanned(&input.ident, "a verb needs #[verb(name = ..., subject = ..., effect = ...)]"))?;
    if let Some(extra) = attrs.next() {
        return Err(syn::Error::new_spanned(extra, "declare a verb in one #[verb(...)]"));
    }
    let (mut name, mut subject, mut effect, mut invocation, mut idempotent, mut set, mut result) =
        (None, None, None, false, false, false, None);
    let mut crew = Vec::new();
    let (mut crew_only, mut here, mut own_session, mut outside) = (false, false, false, None);
    attr.parse_nested_meta(|meta| {
        if meta.path.is_ident("name") {
            name = Some(meta.value()?.parse::<LitStr>()?);
        } else if meta.path.is_ident("subject") {
            subject = Some(meta.value()?.parse::<LitStr>()?);
        } else if meta.path.is_ident("effect") {
            let value = meta.value()?.parse::<LitStr>()?;
            effect = Some(match value.value().as_str() {
                "read" => quote!(::flotilla_verbs::VerbEffect::Read),
                "write" => quote!(::flotilla_verbs::VerbEffect::Write),
                "destructive" => quote!(::flotilla_verbs::VerbEffect::Destructive),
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
        } else if meta.path.is_ident("here") {
            here = true;
        } else if meta.path.is_ident("own_session") {
            own_session = true;
        } else if meta.path.is_ident("outside") {
            outside = Some(meta.value()?.parse::<LitStr>()?);
        } else if meta.path.is_ident("crew_only") {
            crew_only = true;
        } else if meta.path.is_ident("crew") {
            meta.parse_nested_meta(|grant| {
                let variant = match grant.path.get_ident().map(ToString::to_string).as_deref() {
                    Some("own") => quote!(Own),
                    Some("started") => quote!(Started),
                    Some("project") => quote!(Project),
                    Some("supervised") => quote!(Supervised),
                    Some("inbox") => quote!(Inbox),
                    Some("any") => quote!(Any),
                    _ => return Err(grant.error("a crew grant is own, started, project, supervised, inbox or any")),
                };
                crew.push(quote!(::flotilla_verbs::CrewGrant::#variant));
                Ok(())
            })?;
        } else {
            return Err(meta.error(
                "#[verb] accepts name, subject, effect, invocation, idempotent, set, result, crew, crew_only, here, own_session and outside",
            ));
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
    Ok(VerbAttrs {
        name,
        subject,
        effect: effect.ok_or_else(|| missing("effect"))?,
        invocation,
        idempotent,
        set,
        result,
        crew,
        crew_only,
        here,
        own_session,
        outside,
    })
}

fn param(field: &syn::Field) -> syn::Result<TokenStream> {
    let name = field.ident.as_ref().expect("named field").unraw().to_string();
    let ty = &field.ty;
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
            } else {
                return Err(meta.error("#[param] accepts text, options, subject and default"));
            }
            Ok(())
        })?;
    }
    if [text, !options.is_empty(), subject.is_some()].into_iter().filter(|set| *set).count() > 1 {
        return Err(syn::Error::new_spanned(field, "a parameter is text, an enum or a subject, not several"));
    }
    let declared = quote!(<#ty as ::flotilla_verbs::Param>::TYPE);
    let ty_tokens = if text {
        quote!({
            const _: () = assert!(matches!(#declared, ::flotilla_verbs::ParamType::Str), "#[param(text)] is for String fields");
            ::flotilla_verbs::ParamType::Text
        })
    } else if !options.is_empty() {
        quote!({
            const _: () = assert!(matches!(#declared, ::flotilla_verbs::ParamType::Str), "#[param(options(...))] is for String fields");
            ::flotilla_verbs::ParamType::Enum
        })
    } else if let Some(kind) = &subject {
        let kind = kind_path(kind);
        quote!(::flotilla_verbs::ParamType::Subject(#kind))
    } else {
        declared
    };
    // An address is no `Param`: a subject parameter is required unless it is an `Option`.
    let required = match &subject {
        Some(_) => {
            let required = !matches!(ty, syn::Type::Path(path) if path.path.segments.last().is_some_and(|last| last.ident == "Option"));
            quote!(#required)
        }
        None => quote!(<#ty as ::flotilla_verbs::Param>::REQUIRED),
    };
    let default = match &default {
        Some(default) => quote!(::core::option::Option::Some(#default)),
        None => quote!(::core::option::Option::None),
    };
    let help = match doc(field) {
        Some(help) => quote!(::core::option::Option::Some(#help)),
        None => quote!(::core::option::Option::None),
    };
    Ok(quote!(::flotilla_verbs::ParamDeclaration {
        name: #name,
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

pub(crate) fn expand(input: &DeriveInput) -> syn::Result<TokenStream> {
    let attrs = verb_attrs(input)?;
    let params = match &input.data {
        Data::Struct(data) => match &data.fields {
            Fields::Named(fields) => fields.named.iter().map(param).collect::<syn::Result<Vec<_>>>()?,
            Fields::Unit => Vec::new(),
            Fields::Unnamed(fields) => return Err(syn::Error::new_spanned(fields, "a verb's parameters are named fields")),
        },
        _ => return Err(syn::Error::new_spanned(&input.ident, "a verb's parameters are a struct")),
    };
    let ident = &input.ident;
    let (implementation, ty, clause) = input.generics.split_for_impl();
    let VerbAttrs { name, subject, effect, invocation, idempotent, set, result, crew, crew_only, here, own_session, outside } = attrs;
    let outside = match outside {
        Some(verb) => quote!(::core::option::Option::Some(#verb)),
        None => quote!(::core::option::Option::None),
    };
    let subject = kind_path(&subject);
    let result = match result {
        Some(kind) => {
            let kind = kind_path(&kind);
            quote!(::core::option::Option::Some(#kind))
        }
        None => quote!(::core::option::Option::None),
    };
    Ok(quote! {
        impl #implementation ::flotilla_verbs::Verb for #ident #ty #clause {
            fn declaration() -> ::flotilla_verbs::VerbDeclaration {
                ::flotilla_verbs::VerbDeclaration {
                    name: #name,
                    subject: #subject,
                    effect: #effect,
                    invocation: #invocation,
                    idempotent: #idempotent,
                    set: #set,
                    result: #result,
                    crew: ::std::vec![#(#crew),*],
                    crew_only: #crew_only,
                    here: #here,
                    own_session: #own_session,
                    outside: #outside,
                    params: ::std::vec![#(#params),*],
                }
            }
        }
    })
}

/// `::flotilla_verbs::Kind::<Variant>` for a kind written in snake case.
fn kind_path(kind: &LitStr) -> TokenStream {
    let variant: String = kind
        .value()
        .split('_')
        .map(|word| {
            let mut chars = word.chars();
            chars.next().map(|first| first.to_ascii_uppercase().to_string() + chars.as_str()).unwrap_or_default()
        })
        .collect();
    let variant = Ident::new(&variant, kind.span());
    quote!(::flotilla_verbs::Kind::#variant)
}

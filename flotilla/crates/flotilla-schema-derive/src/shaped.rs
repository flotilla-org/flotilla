//! `#[derive(Shaped)]`: a type's description as data, and the two functions that take the type
//! apart and put it together by position. Names and optionality come from the type's serde
//! attributes, of which it takes a closed list; `#[shape(...)]` adds what serde has no word for.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{
    ext::IdentExt,
    parse::{Parse, ParseStream},
    punctuated::Punctuated,
    Attribute, Data, DeriveInput, Expr, ExprLit, Field, Fields, Lit, LitStr, Meta, Path, Token, Type,
};

use crate::serde_names::{snake_case, RenameRule};

const SUPPORTED: &str = "Shaped supports the serde attributes rename, rename_all, tag, content, transparent, default, \
                         skip_serializing_if and flatten, and the shape attributes reference, intern, held and serde";

fn refuse(tokens: impl quote::ToTokens, what: impl std::fmt::Display) -> syn::Error {
    syn::Error::new_spanned(tokens, format!("{what}; {SUPPORTED}"))
}

enum Default {
    Value,
    Path(Path),
}

#[derive(std::default::Default)]
struct Attrs {
    rename: Option<LitStr>,
    rename_all: Option<LitStr>,
    tag: Option<LitStr>,
    content: Option<LitStr>,
    transparent: bool,
    default: Option<Default>,
    omit: Option<TokenStream>,
    flatten: bool,
    meaning: Option<TokenStream>,
    /// `#[shape(serde)]`: serde's traits are answered from the description.
    serde: bool,
    /// `#[shape(undescribed)]`: the field's type has no shape yet.
    undescribed: bool,
}

const ENUM_ALONE: &str = "`rename_all`, `tag` and `content` are read on an enum alone";

impl Attrs {
    /// The value of an attribute that only an enum's own attributes may carry.
    fn of_an_enum(&self) -> Option<&LitStr> {
        self.rename_all.as_ref().or(self.tag.as_ref()).or(self.content.as_ref())
    }

    fn parse(attrs: &[Attribute]) -> syn::Result<Self> {
        let mut parsed = Self::default();
        for attr in attrs.iter().filter(|attr| attr.path().is_ident("serde") || attr.path().is_ident("shape")) {
            let serde = attr.path().is_ident("serde");
            for meta in attr.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)? {
                let name = meta.path().get_ident().map(ToString::to_string).unwrap_or_default();
                match (serde, name.as_str(), &meta) {
                    (true, "rename", Meta::NameValue(value)) => parsed.rename = Some(text(&value.value)?),
                    (true, "rename_all", Meta::NameValue(value)) => parsed.rename_all = Some(text(&value.value)?),
                    (true, "tag", Meta::NameValue(value)) => parsed.tag = Some(text(&value.value)?),
                    (true, "content", Meta::NameValue(value)) => parsed.content = Some(text(&value.value)?),
                    (true, "transparent", Meta::Path(_)) => parsed.transparent = true,
                    (true, "flatten", Meta::Path(_)) => parsed.flatten = true,
                    (true, "default", Meta::Path(_)) => parsed.default = Some(Default::Value),
                    (true, "default", Meta::NameValue(value)) => parsed.default = Some(Default::Path(text(&value.value)?.parse()?)),
                    (true, "skip_serializing_if", Meta::NameValue(value)) => {
                        let path = text(&value.value)?;
                        let when = match path.value().rsplit("::").next().unwrap_or_default() {
                            "is_none" => quote!(Absent),
                            "is_empty" => quote!(Empty),
                            "not" => quote!(False),
                            _ => return Err(refuse(path, "a field is left out when absent, empty or false")),
                        };
                        parsed.omit = Some(when);
                    }
                    (false, "reference", Meta::NameValue(value)) => {
                        let kind = text(&value.value)?;
                        parsed.meaning = Some(quote!(Reference(#kind)));
                    }
                    (false, "intern", Meta::NameValue(value)) => {
                        let domain = text(&value.value)?;
                        parsed.meaning = Some(quote!(Name(#domain)));
                    }
                    (false, "held", Meta::List(held)) => {
                        let Held { ty, format } = held.parse_args()?;
                        parsed.meaning = Some(quote!(Held {
                            shape: <#ty as ::flotilla_schema::shape::HasShape>::SHAPE,
                            format: ::flotilla_schema::shape::Format::#format,
                        }));
                    }
                    (false, "serde", Meta::Path(_)) => parsed.serde = true,
                    (false, "undescribed", Meta::Path(_)) => parsed.undescribed = true,
                    // The table description's own words, which `Describe` reads beside this derive.
                    (false, "child" | "flatten" | "key" | "code", _) => {}
                    _ => return Err(refuse(&meta, format!("unsupported attribute `{name}`"))),
                }
            }
        }
        Ok(parsed)
    }
}

fn text(value: &Expr) -> syn::Result<LitStr> {
    match value {
        Expr::Lit(ExprLit { lit: Lit::Str(value), .. }) => Ok(value.clone()),
        other => Err(refuse(other, "expected a string")),
    }
}

/// `held(Type, json)`: what the key's document is and how it is written.
struct Held {
    ty: Type,
    format: syn::Ident,
}

impl Parse for Held {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let ty = input.parse()?;
        input.parse::<Token![,]>()?;
        let format: syn::Ident = input.parse()?;
        let format = match format.to_string().as_str() {
            "json" => format_ident!("Json"),
            "cbor" => format_ident!("Cbor"),
            _ => return Err(refuse(format, "a held document is `json` or `cbor`")),
        };
        Ok(Self { ty, format })
    }
}

/// The meaning written on a value of `body`, given to the innermost value there.
fn meaning_on(meaning: &TokenStream, body: &TokenStream) -> TokenStream {
    quote!(::flotilla_schema::shape::Meaning::#meaning.on(#body))
}

/// A record's fields: their table, and the expressions that build each in turn.
struct Record {
    table: TokenStream,
    idents: Vec<syn::Ident>,
    takes: Vec<TokenStream>,
    /// The first field with no shape yet, which only a table alone may have.
    undescribed: Option<syn::Ident>,
}

/// `container` is the expression a field that was not written is taken from under `#[serde(default)]` on the type.
fn record<'a>(fields: impl Iterator<Item = &'a Field>, container: bool) -> syn::Result<Record> {
    let mut table = Vec::new();
    let mut idents = Vec::new();
    let mut takes = Vec::new();
    let mut flattened = false;
    let mut undescribed = None;
    for field in fields {
        let attrs = Attrs::parse(&field.attrs)?;
        let ident = field.ident.clone().ok_or_else(|| refuse(field, "expected a named field"))?;
        let name = attrs.rename.as_ref().map_or_else(|| ident.unraw().to_string(), LitStr::value);
        let ty = &field.ty;
        let take = match (&attrs.default, container) {
            (Some(Default::Value), _) => quote!(cells.take_or(#name, ::core::default::Default::default)?),
            (Some(Default::Path(path)), _) => quote!(cells.take_or(#name, #path)?),
            (None, true) => quote!(cells.take_or(#name, || default.#ident)?),
            (None, false) => quote!(cells.take(#name)?),
        };
        let missing = if attrs.default.is_some() || container {
            quote!(Default)
        } else if crate::shape::option_inner(ty).is_some() {
            quote!(Absent)
        } else {
            quote!(Refused)
        };
        if attrs.flatten && std::mem::replace(&mut flattened, true) {
            return Err(refuse(field, "one field of a record is flattened"));
        }
        let omit = attrs.omit.clone().unwrap_or(quote!(Never));
        let flatten = attrs.flatten;
        let meaning = attrs.meaning.as_ref().map_or(quote!(::core::option::Option::None), |meaning| {
            let meaning = meaning_on(meaning, &quote!(<#ty as ::flotilla_schema::shape::HasShape>::SHAPE.body));
            quote!(::core::option::Option::Some(#meaning))
        });
        let shape = if attrs.undescribed {
            undescribed.get_or_insert_with(|| ident.clone());
            quote!(::flotilla_schema::shape::UNDESCRIBED)
        } else {
            quote!(<#ty as ::flotilla_schema::shape::HasShape>::SHAPE)
        };
        table.push(quote!(::flotilla_schema::shape::Field {
            name: #name,
            shape: #shape,
            missing: ::flotilla_schema::shape::Missing::#missing,
            omit: ::flotilla_schema::shape::Omit::#omit,
            flatten: #flatten,
            meaning: #meaning,
        }));
        takes.push(quote!(#ident: #take));
        idents.push(ident);
    }
    Ok(Record { table: quote!(&[#(#table),*]), idents, takes, undescribed })
}

/// The table alone, of a record some of whose fields may not be described yet.
pub(crate) fn expand_table(input: &DeriveInput) -> syn::Result<TokenStream> {
    let attrs = Attrs::parse(&input.attrs)?;
    let (Data::Struct(data), true, false) = (&input.data, input.generics.params.is_empty(), attrs.transparent || attrs.serde) else {
        return Err(refuse(&input.ident, "a table alone is derived for a record with named fields"));
    };
    let Fields::Named(fields) = &data.fields else { return Err(refuse(&data.fields, "use named fields")) };
    let Record { table, .. } = record(fields.named.iter(), attrs.default.is_some())?;
    let ident = &input.ident;
    let name = ident.unraw().to_string();
    Ok(quote! {
        #[automatically_derived]
        impl ::flotilla_schema::shape::HasShape for #ident {
            const SHAPE: &'static ::flotilla_schema::shape::Shape = &::flotilla_schema::shape::Shape {
                name: #name,
                body: ::flotilla_schema::shape::Body::Record(#table),
                meaning: ::flotilla_schema::shape::Meaning::Plain,
            };
        }
    })
}

/// Refuses a field with no shape in a type that is to be built from its table.
fn whole(undescribed: Option<syn::Ident>) -> syn::Result<()> {
    undescribed.map_or(Ok(()), |field| Err(refuse(field, "only `HasShape` takes an undescribed field")))
}

pub(crate) fn expand(input: &DeriveInput) -> syn::Result<TokenStream> {
    if !input.generics.params.is_empty() {
        return Err(refuse(&input.generics, "a described type has no parameters"));
    }
    let attrs = Attrs::parse(&input.attrs)?;
    let ident = &input.ident;
    let name = ident.unraw().to_string();
    // Without a meaning of its own, a newtype has that of what it holds.
    let shape = |body: TokenStream, inner: TokenStream| {
        let meaning = attrs.meaning.as_ref().map_or(inner, |meaning| meaning_on(meaning, &body));
        quote!(const SHAPE: &'static ::flotilla_schema::shape::Shape = &::flotilla_schema::shape::Shape {
            name: #name,
            body: #body,
            meaning: #meaning,
        };)
    };
    let plain = quote!(::flotilla_schema::shape::Meaning::Plain);
    if let (Data::Struct(_), Some(value)) = (&input.data, attrs.of_an_enum()) {
        return Err(refuse(value, ENUM_ALONE));
    }
    let (shape, shaped, field) = match &input.data {
        Data::Struct(data) => match &data.fields {
            Fields::Unnamed(fields) if fields.unnamed.len() == 1 => {
                let ty = &fields.unnamed[0].ty;
                let shape = shape(
                    quote!(<#ty as ::flotilla_schema::shape::HasShape>::SHAPE.body),
                    quote!(<#ty as ::flotilla_schema::shape::HasShape>::SHAPE.meaning),
                );
                let shaped = quote! {
                    fn view(&self) -> ::flotilla_schema::shape::View<'_> {
                        ::flotilla_schema::shape::Shaped::view(&self.0)
                    }
                    fn build(cell: ::flotilla_schema::shape::Cell<'_>) -> ::core::result::Result<Self, ::flotilla_schema::shape::Refused> {
                        ::flotilla_schema::shape::Shaped::build(cell).map(Self)
                    }
                };
                (shape, shaped, None)
            }
            Fields::Named(fields) if !attrs.transparent => {
                let container = attrs.default.is_some();
                let Record { table, idents, takes, undescribed } = record(fields.named.iter(), container)?;
                whole(undescribed)?;
                let shape = shape(quote!(::flotilla_schema::shape::Body::Record(#table)), plain);
                let default = container.then(|| quote!(let default = <Self as ::core::default::Default>::default();));
                let index = 0..idents.len();
                let shaped = quote! {
                    fn view(&self) -> ::flotilla_schema::shape::View<'_> {
                        ::flotilla_schema::shape::View::Record(self)
                    }
                    fn build(cell: ::flotilla_schema::shape::Cell<'_>) -> ::core::result::Result<Self, ::flotilla_schema::shape::Refused> {
                        #default
                        #[allow(unused_mut)]
                        let mut cells = ::flotilla_schema::shape::Cells::of_record(cell)?;
                        ::core::result::Result::Ok(Self { #(#takes),* })
                    }
                };
                let field = quote!(match index {
                    #(#index => ::flotilla_schema::shape::Shaped::view(&self.#idents),)*
                    _ => ::flotilla_schema::shape::View::Missing,
                });
                (shape, shaped, Some(field))
            }
            other => return Err(refuse(other, "use named fields or a single-field newtype")),
        },
        Data::Enum(data) => {
            let rule = RenameRule::parse(attrs.rename_all.clone())?;
            let (mut table, mut views, mut fields, mut builds) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
            for (position, variant) in data.variants.iter().enumerate() {
                let given = Attrs::parse(&variant.attrs)?;
                if let Some(value) = given.of_an_enum() {
                    return Err(refuse(value, ENUM_ALONE));
                }
                let label = &variant.ident;
                let name = given.rename.as_ref().map_or_else(|| rule.apply(&label.unraw().to_string()), LitStr::value);
                views.push(quote!(Self::#label { .. } => #position));
                let payload = match &variant.fields {
                    Fields::Unit => {
                        builds.push(quote!(#position => Self::#label));
                        quote!(Nothing)
                    }
                    Fields::Unnamed(one) if one.unnamed.len() == 1 => {
                        let ty = &one.unnamed[0].ty;
                        fields.push(quote!(Self::#label(value) if index == 0 => ::flotilla_schema::shape::Shaped::view(value)));
                        let at = snake_case(&label.unraw().to_string());
                        builds.push(quote!(#position => Self::#label(cells.take(#at)?)));
                        quote!(One(<#ty as ::flotilla_schema::shape::HasShape>::SHAPE))
                    }
                    Fields::Named(named) => {
                        let Record { table, idents, takes, undescribed } = record(named.named.iter(), false)?;
                        whole(undescribed)?;
                        let binding: Vec<_> = (0..idents.len()).map(|at| format_ident!("field{at}")).collect();
                        let index = 0..idents.len();
                        if !idents.is_empty() {
                            fields.push(quote!(Self::#label { #(#idents: #binding),* } => match index {
                                #(#index => ::flotilla_schema::shape::Shaped::view(#binding),)*
                                _ => ::flotilla_schema::shape::View::Missing,
                            }));
                        }
                        builds.push(quote!(#position => Self::#label { #(#takes),* }));
                        quote!(Record(#table))
                    }
                    other => return Err(refuse(other, "use named fields or a single-field variant")),
                };
                table.push(quote!(::flotilla_schema::shape::Variant {
                    name: #name,
                    payload: ::flotilla_schema::shape::Payload::#payload,
                }));
            }
            let tagging = match (&attrs.tag, &attrs.content) {
                (None, None) => quote!(Outside),
                (Some(tag), None) => quote!(Beside { tag: #tag }),
                (Some(tag), Some(content)) => quote!(Apart { tag: #tag, content: #content }),
                (None, Some(content)) => return Err(refuse(content, "`content` needs a `tag`")),
            };
            let shape = shape(
                quote!(::flotilla_schema::shape::Body::Choice(::flotilla_schema::shape::Choice {
                    tagging: ::flotilla_schema::shape::Tagging::#tagging,
                    variants: &[#(#table),*],
                })),
                plain,
            );
            let shaped = quote! {
                fn view(&self) -> ::flotilla_schema::shape::View<'_> {
                    let variant = match self { #(#views),* };
                    ::flotilla_schema::shape::View::Choice(variant, self)
                }
                fn build(cell: ::flotilla_schema::shape::Cell<'_>) -> ::core::result::Result<Self, ::flotilla_schema::shape::Refused> {
                    #[allow(unused_mut, unused_variables)]
                    let (variant, mut cells) = ::flotilla_schema::shape::Cells::of_choice(cell)?;
                    ::core::result::Result::Ok(match variant {
                        #(#builds,)*
                        _ => return ::core::result::Result::Err(::flotilla_schema::shape::Refused::new("no such variant")),
                    })
                }
            };
            let field = quote! {
                let _ = index;
                #[allow(unreachable_patterns)]
                match self { #(#fields,)* _ => ::flotilla_schema::shape::View::Missing }
            };
            (shape, shaped, Some(field))
        }
        Data::Union(data) => return Err(refuse(data.union_token, "a union has no description")),
    };
    let fields = field.map(|field| {
        quote! {
            #[automatically_derived]
            impl ::flotilla_schema::shape::Fields for #ident {
                fn field(&self, index: usize) -> ::flotilla_schema::shape::View<'_> {
                    #field
                }
            }
        }
    });
    let serde = attrs.serde.then(|| {
        quote! {
            #[automatically_derived]
            impl ::serde::Serialize for #ident {
                fn serialize<S: ::serde::Serializer>(&self, serializer: S) -> ::core::result::Result<S::Ok, S::Error> {
                    ::flotilla_schema::shape::write(self, serializer)
                }
            }
            #[automatically_derived]
            impl<'de> ::serde::Deserialize<'de> for #ident {
                fn deserialize<D: ::serde::Deserializer<'de>>(deserializer: D) -> ::core::result::Result<Self, D::Error> {
                    ::flotilla_schema::shape::read(deserializer)
                }
            }
        }
    });
    Ok(quote! {
        #[automatically_derived]
        impl ::flotilla_schema::shape::HasShape for #ident {
            #shape
        }
        #[automatically_derived]
        impl ::flotilla_schema::shape::Shaped for #ident {
            #shaped
        }
        #fields
        #serde
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour: what the description cannot hold is refused where it is written, naming what can be.
    #[test]
    fn a_type_the_description_cannot_hold_is_refused() {
        let cases = [
            quote!(
                struct A {
                    #[shape(number = 1)]
                    a: u8,
                }
            ),
            quote!(
                struct A {
                    #[shape(held(B, yaml))]
                    a: String,
                }
            ),
            quote!(
                struct A {
                    #[serde(alias = "b")]
                    a: u8,
                }
            ),
            quote!(
                struct A {
                    #[serde(default, skip_serializing_if = "u8::is_zero")]
                    a: u8,
                }
            ),
            quote!(
                #[serde(content = "c")]
                enum A {
                    B,
                }
            ),
            quote!(
                enum A {
                    B(u8, u8),
                }
            ),
        ];
        for case in cases {
            let refused = expand(&syn::parse2(case.clone()).expect("parse")).expect_err("refused").to_string();
            assert!(refused.contains(SUPPORTED), "{case} was refused without naming the list: {refused}");
        }
        for case in [
            quote!(
                #[serde(rename_all = "camelCase")]
                struct A {
                    a: u8,
                }
            ),
            quote!(
                #[serde(tag = "kind")]
                struct A {
                    a: u8,
                }
            ),
            quote!(
                #[serde(content = "value")]
                struct A {
                    a: u8,
                }
            ),
            quote!(
                enum A {
                    #[serde(rename_all = "camelCase")]
                    B { a: u8 },
                }
            ),
            quote!(
                enum A {
                    #[serde(tag = "kind")]
                    B { a: u8 },
                }
            ),
            quote!(
                enum A {
                    #[serde(content = "value")]
                    B { a: u8 },
                }
            ),
        ] {
            let refused = expand(&syn::parse2(case.clone()).expect("parse")).expect_err("refused").to_string();
            assert!(refused.contains(ENUM_ALONE), "{case} was refused for another reason: {refused}");
        }
        let held = quote!(
            struct A {
                #[shape(held(B, json))]
                a: String,
            }
        );
        assert!(expand(&syn::parse2(held).expect("parse")).is_ok());
    }
}

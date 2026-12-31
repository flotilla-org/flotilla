//! `#[derive(Verb)]` for a service that adds no keys of its own to `#[verb(...)]`: those of
//! `rigging-verbs-codegen`, and `service = <type>`, the `rigging_verbs_serve::Service` serving the
//! verb, whose terms are their default.
use proc_macro::TokenStream;
use quote::{ToTokens, quote};
use rigging_verbs_codegen::{Terms, expand};
use syn::{DeriveInput, Type, meta::ParseNestedMeta};

#[derive(Default)]
struct Plain {
    service: Option<Type>,
}

impl Terms for Plain {
    const KEYS: &'static str = "and service";

    fn root(&self) -> proc_macro2::TokenStream {
        quote!(::rigging_verbs_serve)
    }

    fn read(&mut self, meta: &ParseNestedMeta<'_>) -> syn::Result<bool> {
        if !meta.path.is_ident("service") {
            return Ok(false);
        }
        self.service = Some(meta.value()?.parse()?);
        Ok(true)
    }

    fn service(&self, verb: &DeriveInput) -> syn::Result<proc_macro2::TokenStream> {
        let service = self.service.as_ref().ok_or_else(|| syn::Error::new_spanned(&verb.ident, "#[verb] needs service"))?;
        Ok(service.to_token_stream())
    }

    fn terms(&self) -> proc_macro2::TokenStream {
        quote!(::core::default::Default::default())
    }
}

#[proc_macro_derive(Verb, attributes(verb, param))]
pub fn derive_verb(input: TokenStream) -> TokenStream {
    let input = syn::parse_macro_input!(input as DeriveInput);
    expand(&input, Plain::default()).unwrap_or_else(syn::Error::into_compile_error).into()
}

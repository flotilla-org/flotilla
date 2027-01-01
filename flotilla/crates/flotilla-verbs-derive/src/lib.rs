//! `#[derive(Verb)]` for flotilla's verbs (#4197): what `rigging-verbs-codegen` generates for any
//! service's, with flotilla's own keys of `#[verb(...)]`: `crew(own, started, project, supervised)`,
//! the ways a crew caller may reach the verb's subjects (#4967), `crew_only`, a verb only a crew
//! runs, `here`, a verb run where the caller connects rather than at its subject's home (#4967),
//! `own_session`, a verb on the session that calls it, and `outside = "verb"`, the verb a session
//! flotilla did not start runs instead (#5459).
use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::quote;
use rigging_verbs_codegen::{expand, Terms};
use syn::{meta::ParseNestedMeta, DeriveInput, LitStr};

#[derive(Default)]
struct Flotilla {
    crew: Vec<Tokens>,
    crew_only: bool,
    here: bool,
    own_session: bool,
    outside: Option<LitStr>,
}

impl Terms for Flotilla {
    const KEYS: &'static str = "crew, crew_only, here, own_session and outside";

    fn root(&self) -> Tokens {
        quote!(::flotilla_verbs::serve)
    }

    fn read(&mut self, meta: &ParseNestedMeta<'_>) -> syn::Result<bool> {
        if meta.path.is_ident("here") {
            self.here = true;
        } else if meta.path.is_ident("own_session") {
            self.own_session = true;
        } else if meta.path.is_ident("outside") {
            self.outside = Some(meta.value()?.parse::<LitStr>()?);
        } else if meta.path.is_ident("crew_only") {
            self.crew_only = true;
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
                self.crew.push(quote!(::flotilla_verbs::CrewGrant::#variant));
                Ok(())
            })?;
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    fn service(&self, _: &DeriveInput) -> syn::Result<Tokens> {
        Ok(quote!(::flotilla_verbs::Flotilla))
    }

    fn terms(&self) -> Tokens {
        let Self { crew, crew_only, here, own_session, outside } = self;
        let outside = match outside {
            Some(verb) => quote!(::core::option::Option::Some(#verb)),
            None => quote!(::core::option::Option::None),
        };
        quote!(::flotilla_verbs::Terms {
            crew: ::std::vec![#(#crew),*],
            crew_only: #crew_only,
            here: #here,
            own_session: #own_session,
            outside: #outside,
        })
    }
}

/// A native verb's declaration from its parameter struct; see `flotilla_verbs::Verb`.
#[proc_macro_derive(Verb, attributes(verb, param))]
pub fn derive_verb(input: TokenStream) -> TokenStream {
    let input = syn::parse_macro_input!(input as DeriveInput);
    expand(&input, Flotilla::default()).unwrap_or_else(syn::Error::into_compile_error).into()
}

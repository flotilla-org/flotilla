//! `#[derive(HeapBytes)]`: the sum of the fields', so a field added later is counted too.
//!
//! `#[heap(skip)]` leaves a field out: it holds nothing on the heap, or another part claims it.
//! `#[heap(with = path)]` measures it with a function of its own, `fn(&Field) -> usize`.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::{format_ident, quote};
use syn::{Data, DeriveInput, Error, Field, Fields, Path, parse_macro_input, parse_quote};

#[proc_macro_derive(HeapBytes, attributes(heap))]
pub fn heap_bytes(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    derive(input).unwrap_or_else(Error::into_compile_error).into()
}

enum Measure {
    Own,
    Skip,
    With(Path),
}

fn measure(field: &Field) -> Result<Measure, Error> {
    let mut measure = Measure::Own;
    for attribute in field.attrs.iter().filter(|attribute| attribute.path().is_ident("heap")) {
        attribute.parse_nested_meta(|meta| {
            if meta.path.is_ident("skip") {
                measure = Measure::Skip;
            } else if meta.path.is_ident("with") {
                measure = Measure::With(meta.value()?.parse()?);
            } else {
                return Err(meta.error("expected `skip` or `with = path`"));
            }
            Ok(())
        })?;
    }
    Ok(measure)
}

/// The pattern that binds `fields`, and the sum of what they hold.
fn sum(fields: &Fields) -> Result<(Tokens, Tokens), Error> {
    let (mut patterns, mut terms) = (Vec::new(), Vec::new());
    for (at, field) in fields.iter().enumerate() {
        let bound = format_ident!("field_{at}");
        let pattern = match measure(field)? {
            Measure::Own => {
                terms.push(quote!(::rigging_alloc::held::HeapBytes::heap_bytes(#bound)));
                quote!(#bound)
            }
            Measure::With(path) => {
                terms.push(quote!(#path(#bound)));
                quote!(#bound)
            }
            Measure::Skip => quote!(_),
        };
        patterns.push(match &field.ident {
            Some(name) => quote!(#name: #pattern),
            None => pattern,
        });
    }
    let pattern = match fields {
        Fields::Named(_) => quote!({ #(#patterns),* }),
        Fields::Unnamed(_) => quote!((#(#patterns),*)),
        Fields::Unit => quote!(),
    };
    Ok((pattern, quote!(0 #(+ #terms)*)))
}

fn derive(input: DeriveInput) -> Result<Tokens, Error> {
    let name = &input.ident;
    let arms = match &input.data {
        Data::Struct(data) => {
            let (pattern, sum) = sum(&data.fields)?;
            vec![quote!(Self #pattern => #sum)]
        }
        Data::Enum(data) => {
            let arm = |variant: &syn::Variant| {
                let (name, (pattern, sum)) = (&variant.ident, sum(&variant.fields)?);
                Ok(quote!(Self::#name #pattern => #sum))
            };
            data.variants.iter().map(arm).collect::<Result<Vec<_>, Error>>()?
        }
        Data::Union(_) => return Err(Error::new_spanned(name, "a union does not say what it holds")),
    };
    let mut generics = input.generics.clone();
    for parameter in input.generics.type_params() {
        let parameter = &parameter.ident;
        generics.make_where_clause().predicates.push(parse_quote!(#parameter: ::rigging_alloc::held::HeapBytes));
    }
    let (implemented, types, bounds) = generics.split_for_impl();
    let body = if arms.is_empty() { quote!(match *self {}) } else { quote!(match self { #(#arms),* }) };
    Ok(quote! {
        #[automatically_derived]
        impl #implemented ::rigging_alloc::held::HeapBytes for #name #types #bounds {
            fn heap_bytes(&self) -> usize {
                #body
            }
        }
    })
}

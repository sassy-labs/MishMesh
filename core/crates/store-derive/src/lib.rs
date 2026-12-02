//! `#[derive(Table)]` for `mishmesh-store`. Use it through `mishmesh_store::Table`.
//!
//! ```ignore
//! #[derive(Table)]
//! #[table(class = Authored, chunk_rows = 64)] // `name = "..."` overrides the struct name
//! pub struct Node {
//!     pub name: String,
//!     #[index]
//!     pub parent: Option<Handle<Node>>,
//!     pub order: OrderKey,
//!     #[hint(color)] // or `angle`, `index`: how frontends show it
//!     pub tint: [f32; 3],
//! }
//! ```
//!
//! generates `impl Table for Node` (one column per field, in field order), a `Column` constant
//! per field (`Node::NAME`, `Node::PARENT`, `Node::ORDER`, with the field's visibility and docs),
//! an index for every `#[index]` field, and `impl Row for Node` for whole-row inserts and reads.

use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use syn::{Data, DeriveInput, Error, Fields, Ident, LitInt, LitStr, parse_macro_input};

#[proc_macro_derive(Table, attributes(table, index, hint))]
pub fn derive_table(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand(&input)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

fn expand(input: &DeriveInput) -> syn::Result<TokenStream2> {
    let ident = &input.ident;
    if !input.generics.params.is_empty() {
        return Err(Error::new_spanned(
            &input.generics,
            "tables can't be generic",
        ));
    }

    let mut name = LitStr::new(&ident.to_string(), ident.span());
    let mut class: Option<Ident> = None;
    let mut chunk_rows: Option<LitInt> = None;
    for attr in input.attrs.iter().filter(|a| a.path().is_ident("table")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("name") {
                name = meta.value()?.parse()?;
            } else if meta.path.is_ident("class") {
                let value: Ident = meta.value()?.parse()?;
                if !["Authored", "Session", "Derived"].contains(&value.to_string().as_str()) {
                    return Err(Error::new_spanned(
                        value,
                        "class must be Authored, Session or Derived",
                    ));
                }
                class = Some(value);
            } else if meta.path.is_ident("chunk_rows") {
                chunk_rows = Some(meta.value()?.parse()?);
            } else {
                return Err(meta.error("expected `name`, `class` or `chunk_rows`"));
            }
            Ok(())
        })?;
    }
    let class = class.ok_or_else(|| {
        Error::new(
            Span::call_site(),
            "missing #[table(class = Authored | Session | Derived)]",
        )
    })?;

    let fields = match &input.data {
        Data::Struct(data) => match &data.fields {
            Fields::Named(fields) => &fields.named,
            _ => {
                return Err(Error::new_spanned(
                    ident,
                    "#[derive(Table)] needs named fields",
                ));
            }
        },
        _ => return Err(Error::new_spanned(ident, "#[derive(Table)] needs a struct")),
    };
    if fields.len() > 64 {
        return Err(Error::new_spanned(ident, "a table has at most 64 columns"));
    }

    let mut constants = Vec::new();
    let mut columns = Vec::new();
    let mut indexes = Vec::new();
    let mut writes = Vec::new();
    let mut reads = Vec::new();
    for (index, field) in fields.iter().enumerate() {
        let field_ident = field.ident.as_ref().expect("named field");
        let column_name = field_ident.to_string().trim_start_matches("r#").to_owned();
        let constant = format_ident!("{}", column_name.to_uppercase(), span = field_ident.span());
        let ty = &field.ty;
        let vis = &field.vis;
        let docs = field.attrs.iter().filter(|a| a.path().is_ident("doc"));
        let index = u16::try_from(index).expect("at most 64 columns");

        constants.push(quote! {
            #(#docs)*
            #vis const #constant: ::mishmesh_store::Column<#ident, #ty> =
                ::mishmesh_store::Column::new(#index);
        });
        let mut hint = None;
        for attr in field.attrs.iter().filter(|a| a.path().is_ident("hint")) {
            attr.parse_nested_meta(|meta| {
                let variant = match meta.path.get_ident().map(Ident::to_string).as_deref() {
                    Some("color") => "Color",
                    Some("angle") => "Angle",
                    Some("index") => "Index",
                    _ => return Err(meta.error("expected `color`, `angle` or `index`")),
                };
                hint = Some(format_ident!("{}", variant));
                Ok(())
            })?;
        }
        let hint = hint.map(|h| quote! { .with_hint(::mishmesh_store::Hint::#h) });
        columns.push(quote! { ::mishmesh_store::ColumnDef::new::<#ty>(#column_name) #hint });
        if field.attrs.iter().any(|a| a.path().is_ident("index")) {
            indexes.push(quote! { ::mishmesh_store::IndexDef::new(Self::#constant) });
        }
        writes.push(quote! {
            tx.set(Self::#constant, handle, self.#field_ident)
                .expect("a freshly inserted row is live");
        });
        reads.push(quote! {
            #field_ident: ::core::clone::Clone::clone(read.get(Self::#constant, handle)?)
        });
    }
    let chunk_rows = chunk_rows.map(|rows| quote! { const CHUNK_ROWS: u32 = #rows; });

    Ok(quote! {
        impl ::mishmesh_store::Table for #ident {
            const TABLE_NAME: &'static str = #name;
            const TABLE_CLASS: ::mishmesh_store::TableClass = ::mishmesh_store::TableClass::#class;
            #chunk_rows

            fn columns() -> ::std::vec::Vec<::mishmesh_store::ColumnDef> {
                ::std::vec![#(#columns),*]
            }

            fn indexes() -> ::std::vec::Vec<::mishmesh_store::IndexDef> {
                ::std::vec![#(#indexes),*]
            }
        }

        impl #ident {
            #(#constants)*
        }

        impl ::mishmesh_store::Row for #ident {
            fn insert_into(
                self,
                tx: &mut ::mishmesh_store::Transaction<'_>,
            ) -> ::mishmesh_store::Handle<Self> {
                let handle = tx.insert::<Self>();
                #(#writes)*
                handle
            }

            fn read_from<R: ::mishmesh_store::Read + ?::core::marker::Sized>(
                read: &R,
                handle: ::mishmesh_store::Handle<Self>,
            ) -> ::core::result::Result<Self, ::mishmesh_store::StoreError> {
                ::core::result::Result::Ok(Self { #(#reads),* })
            }
        }
    })
}

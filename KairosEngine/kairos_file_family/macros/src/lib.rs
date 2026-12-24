//! The `#[file_family]` declaration macro.
//!
//! It is applied to exactly one of two impl blocks:
//!
//! * `impl Asset for YourAsset {}` — an asset-backed family. The macro adds the
//!   `FileFamily` impl, its seal and the inventory submission. A
//!   `project_asset` also gets its `ProjectAssetType` impl from the same
//!   `asset_type` literal; when that optional field is omitted the type id is
//!   the family id, so a family whose two ids match writes it only once.
//! * `impl FileFamily for YourFamily {}` — a family whose carrier is not an
//!   `Asset` yet (an empty document marker, a source format such as glTF).
//!   The macro fills in the associated `FAMILIES` constant and submits it.
//!
//! It deliberately does not apply to a bare type declaration: the declaration
//! belongs on the impl where the type becomes an asset (or an explicit file
//! family). `#[file_family(internal)]` is the explicit "this Asset is a
//! runtime-internal value, not a file family" choice. Without the attribute an
//! `Asset` does not satisfy its `FileFamily` supertrait and does not compile.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::parse::Parser;
use syn::punctuated::Punctuated;
use syn::{Expr, Item, LitStr, Meta, Token};

#[proc_macro_attribute]
pub fn file_family(args: TokenStream, item: TokenStream) -> TokenStream {
    match expand(args.into(), item.into()) {
        Ok(tokens) => tokens.into(),
        Err(error) => error.to_compile_error().into(),
    }
}

#[derive(Default)]
struct Declaration {
    internal: bool,
    id: Option<LitStr>,
    extensions: Vec<LitStr>,
    has_extensions: bool,
    search_aliases: Vec<LitStr>,
    has_search_aliases: bool,
    icon: Option<LitStr>,
    thumbnail: Option<bool>,
    delete_confirm: Option<bool>,
    open: Option<TokenStream2>,
    create: Option<TokenStream2>,
    role: Option<String>,
    asset_type: Option<LitStr>,
}

fn string_literal(expr: Expr, what: &str) -> syn::Result<LitStr> {
    match expr {
        Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(value),
            ..
        }) => Ok(value),
        other => Err(syn::Error::new_spanned(
            other,
            format!("{what} takes a string literal"),
        )),
    }
}

fn bool_literal(expr: Expr, what: &str) -> syn::Result<bool> {
    match expr {
        Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Bool(value),
            ..
        }) => Ok(value.value),
        other => Err(syn::Error::new_spanned(
            other,
            format!("{what} takes `true` or `false`"),
        )),
    }
}

fn string_array(expr: Expr, what: &str) -> syn::Result<Vec<LitStr>> {
    let Expr::Array(array) = expr else {
        return Err(syn::Error::new_spanned(
            expr,
            format!("{what} takes an array of string literals"),
        ));
    };
    array
        .elems
        .into_iter()
        .map(|element| string_literal(element, what))
        .collect()
}

fn open_expr(expr: Expr) -> syn::Result<TokenStream2> {
    if let Expr::Call(call) = &expr
        && let Expr::Path(path) = call.func.as_ref()
        && let Some(ident) = path.path.get_ident()
        && ident == "sniffed"
    {
        let mut args = call.args.iter();
        let Some(kind) = args.next() else {
            return Err(syn::Error::new_spanned(
                &expr,
                "sniffed takes an editor kind and a fallback, e.g. `sniffed(ImageEditor, system_default)`",
            ));
        };
        let Some(fallback) = args.next() else {
            return Err(syn::Error::new_spanned(
                &expr,
                "sniffed takes an editor kind and a fallback, e.g. `sniffed(ImageEditor, system_default)`",
            ));
        };
        if let Some(extra) = args.next() {
            return Err(syn::Error::new_spanned(
                extra,
                "sniffed takes exactly two arguments: an editor kind and a fallback",
            ));
        }
        let Expr::Path(kind) = kind else {
            return Err(syn::Error::new_spanned(
                kind,
                "the editor kind is a bare variant name, e.g. `ImageEditor`",
            ));
        };
        let kind_ident = kind.path.get_ident().ok_or_else(|| {
            syn::Error::new_spanned(
                &kind.path,
                "the editor kind is a bare variant name, e.g. `ImageEditor`",
            )
        })?;
        let fallback_ident = match fallback {
            Expr::Path(path) => path.path.get_ident(),
            _ => None,
        }
        .ok_or_else(|| {
            syn::Error::new_spanned(fallback, "the fallback is `system_default` or `ask`")
        })?;
        let fallback = match fallback_ident.to_string().as_str() {
            "system_default" => quote! {
                ::kairos_file_family::__macro::OpenFallback::SystemDefault
            },
            "ask" => quote! {
                ::kairos_file_family::__macro::OpenFallback::Ask
            },
            other => {
                return Err(syn::Error::new_spanned(
                    fallback_ident,
                    format!("unknown sniffed fallback `{other}`; use `system_default` or `ask`"),
                ));
            }
        };
        return Ok(quote! {
            ::kairos_file_family::__macro::OpenDefault::Sniffed {
                kind: ::kairos_file_family::__macro::DetectedAppKind::#kind_ident,
                fallback: #fallback,
            }
        });
    }
    if let Expr::Path(path) = &expr
        && let Some(ident) = path.path.get_ident()
    {
        let name = ident.to_string();
        let mapped = match name.as_str() {
            "system_default" => quote! {
                ::kairos_file_family::__macro::OpenDefault::System(
                    ::kairos_file_family::__macro::OpenFallback::SystemDefault
                )
            },
            "system_ask" => quote! {
                ::kairos_file_family::__macro::OpenDefault::System(
                    ::kairos_file_family::__macro::OpenFallback::Ask
                )
            },
            "internal_inspector" => quote! {
                ::kairos_file_family::__macro::OpenDefault::Internal(
                    ::kairos_file_family::__macro::InternalOpen::Inspector
                )
            },
            "internal_preview" => quote! {
                ::kairos_file_family::__macro::OpenDefault::Internal(
                    ::kairos_file_family::__macro::InternalOpen::Preview
                )
            },
            other => {
                return Err(syn::Error::new_spanned(
                    ident,
                    format!(
                        "unknown open policy `{other}`; use system_default, system_ask, sniffed(EditorKind, system_default|ask), internal_inspector or internal_preview"
                    ),
                ));
            }
        };
        return Ok(mapped);
    }
    Ok(quote! { #expr })
}

fn expand(args: TokenStream2, item: TokenStream2) -> syn::Result<TokenStream2> {
    let item = syn::parse2::<Item>(item)?;
    let Item::Impl(mut item) = item else {
        return Err(syn::Error::new_spanned(
            item,
            "#[file_family] applies to an `impl Asset for T` or `impl FileFamily for T` block, not to a bare type declaration",
        ));
    };
    let metas = Punctuated::<Meta, Token![,]>::parse_terminated.parse2(args)?;
    let mut decl = Declaration::default();

    for meta in metas {
        let Meta::NameValue(name_value) = meta else {
            if let Meta::Path(path) = &meta
                && path.is_ident("internal")
            {
                decl.internal = true;
                continue;
            }
            return Err(syn::Error::new_spanned(
                meta,
                "expected `internal`, or name = value fields",
            ));
        };
        let Some(name) = name_value.path.get_ident() else {
            return Err(syn::Error::new_spanned(
                &name_value.path,
                "expected a single field name",
            ));
        };
        let name = name.to_string();
        match name.as_str() {
            "id" => decl.id = Some(string_literal(name_value.value, "id")?),
            "extensions" => {
                decl.extensions = string_array(name_value.value, "extensions")?;
                decl.has_extensions = true;
            }
            "search_aliases" => {
                decl.search_aliases = string_array(name_value.value, "search_aliases")?;
                decl.has_search_aliases = true;
            }
            "icon" => decl.icon = Some(string_literal(name_value.value, "icon")?),
            "thumbnail" => decl.thumbnail = Some(bool_literal(name_value.value, "thumbnail")?),
            "delete_confirm" => {
                decl.delete_confirm = Some(bool_literal(name_value.value, "delete_confirm")?);
            }
            "open" => decl.open = Some(open_expr(name_value.value)?),
            "create" => {
                let value = name_value.value;
                decl.create = Some(quote! { #value });
            }
            "role" => {
                let value = match &name_value.value {
                    Expr::Path(path) => path
                        .path
                        .get_ident()
                        .map(ToString::to_string)
                        .or_else(|| path.path.segments.last().map(|s| s.ident.to_string())),
                    Expr::Lit(syn::ExprLit {
                        lit: syn::Lit::Str(role),
                        ..
                    }) => Some(role.value()),
                    _ => None,
                };
                let Some(value) = value else {
                    return Err(syn::Error::new_spanned(
                        name_value.value,
                        "role takes project_asset, document, source or companion",
                    ));
                };
                decl.role = Some(value);
            }
            "asset_type" => {
                decl.asset_type = Some(string_literal(name_value.value, "asset_type")?);
            }
            other => {
                return Err(syn::Error::new_spanned(
                    &name_value.path,
                    format!("unknown file_family field `{other}`"),
                ));
            }
        }
    }

    if decl.internal {
        if decl.id.is_some()
            || decl.has_extensions
            || decl.has_search_aliases
            || decl.icon.is_some()
            || decl.thumbnail.is_some()
            || decl.delete_confirm.is_some()
            || decl.open.is_some()
            || decl.create.is_some()
            || decl.role.is_some()
            || decl.asset_type.is_some()
        {
            return Err(syn::Error::new(
                proc_macro2::Span::call_site(),
                "`internal` cannot be combined with file-family fields",
            ));
        }
    } else {
        let missing = [
            (decl.id.is_none(), "id = \"...\""),
            (decl.extensions.is_empty(), "extensions = [\"...\"]"),
            (
                decl.search_aliases.is_empty() && !decl.has_search_aliases,
                "search_aliases = []",
            ),
            (decl.icon.is_none(), "icon = \"...\""),
            (decl.thumbnail.is_none(), "thumbnail = true|false"),
            (decl.delete_confirm.is_none(), "delete_confirm = true|false"),
            (
                decl.open.is_none(),
                "open = system_default|sniffed(EditorKind, ...)|...",
            ),
            (decl.create.is_none(), "create = &[...]"),
            (
                decl.role.is_none(),
                "role = project_asset|document|source|companion",
            ),
        ];
        if let Some((_, expected)) = missing.into_iter().find(|(is_missing, _)| *is_missing) {
            return Err(syn::Error::new(
                proc_macro2::Span::call_site(),
                format!(
                    "a file family must declare {expected}; a new family is not complete without all of its metadata"
                ),
            ));
        }
    }

    let trait_name = item
        .trait_
        .as_ref()
        .and_then(|(_, path, _)| path.segments.last())
        .map(|segment| segment.ident.to_string());
    let on_asset = trait_name.as_deref() == Some("Asset");
    let on_family = trait_name.as_deref() == Some("FileFamily");
    if !on_asset && !on_family {
        return Err(syn::Error::new_spanned(
            &item,
            "#[file_family] applies to an `impl Asset for T` or `impl FileFamily for T` block",
        ));
    }
    if decl.role.as_deref() == Some("project_asset") && !on_asset {
        return Err(syn::Error::new_spanned(
            &item.self_ty,
            "a `project_asset` family must be declared on its `impl Asset for T` block so that the same declaration can supply `ProjectAssetType`",
        ));
    }
    if !item.generics.params.is_empty() || item.generics.where_clause.is_some() {
        return Err(syn::Error::new_spanned(
            &item.generics,
            "file families cannot be generic (the declaration is a static family table)",
        ));
    }

    let self_ty = &item.self_ty;
    let sealed = quote! {
        impl ::kairos_file_family::__sealed::Sealed for #self_ty {}
    };

    if decl.internal {
        let families: TokenStream2 = if on_family {
            let const_item: syn::ImplItem = syn::parse_quote! {
                const FAMILIES: &'static [::kairos_file_family::__macro::FileFamilyDef] = &[];
            };
            item.items.push(const_item);
            quote! {}
        } else {
            quote! {
                impl ::kairos_file_family::__macro::FileFamily for #self_ty {
                    const FAMILIES: &'static [::kairos_file_family::__macro::FileFamilyDef] = &[];
                }
            }
        };
        return Ok(quote! {
            #item
            #sealed
            #families
        });
    }

    let id = decl.id.as_ref().expect("checked above");
    let extensions = &decl.extensions;
    let search_aliases = &decl.search_aliases;
    let icon = decl.icon.as_ref().expect("checked above");
    let thumbnail = decl.thumbnail.expect("checked above");
    let delete_confirm = decl.delete_confirm.expect("checked above");
    let open = decl.open.as_ref().expect("checked above");
    let create = decl.create.as_ref().expect("checked above");
    let role = match decl.role.as_deref() {
        Some("project_asset") => {
            quote! { ::kairos_file_family::__macro::FileFamilyRole::ProjectAsset }
        }
        Some("document") => quote! { ::kairos_file_family::__macro::FileFamilyRole::Document },
        Some("source") => quote! { ::kairos_file_family::__macro::FileFamilyRole::Source },
        Some("companion") => quote! { ::kairos_file_family::__macro::FileFamilyRole::Companion },
        Some(other) => {
            return Err(syn::Error::new(
                proc_macro2::Span::call_site(),
                format!("unknown file-family role `{other}`"),
            ));
        }
        None => unreachable!("checked above"),
    };
    let is_project_asset = decl.role.as_deref() == Some("project_asset");
    let asset_type = match (&decl.asset_type, is_project_asset) {
        (Some(asset_type), true) => {
            quote! { ::std::option::Option::Some(#asset_type) }
        }
        (None, true) => quote! { ::std::option::Option::Some(#id) },
        (Some(_), false) => {
            return Err(syn::Error::new_spanned(
                decl.asset_type.as_ref().unwrap(),
                "`asset_type` belongs only to a project_asset family",
            ));
        }
        (None, false) => quote! { ::std::option::Option::None },
    };
    let project_asset_type_impl = if is_project_asset {
        let project_asset_type = decl.asset_type.as_ref().unwrap_or(id);
        quote! {
            impl ::kairos_asset::project::ProjectAssetType for #self_ty {
                const PROJECT_ASSET_TYPE: &'static str = #project_asset_type;
            }
        }
    } else {
        quote! {}
    };
    let def = quote! {
        ::kairos_file_family::__macro::FileFamilyDef {
            id: #id,
            extensions: &[#(#extensions),*],
            search_aliases: &[#(#search_aliases),*],
            icon: #icon,
            thumbnail: #thumbnail,
            delete_confirm: #delete_confirm,
            open: #open,
            create: #create,
            role: #role,
            asset_type: #asset_type,
        }
    };

    if on_family {
        if item
            .items
            .iter()
            .any(|item| matches!(item, syn::ImplItem::Const(item) if item.ident == "FAMILIES"))
        {
            return Err(syn::Error::new_spanned(
                &item,
                "`#[file_family]` supplies `FAMILIES`; do not write it by hand",
            ));
        }
        let const_item: syn::ImplItem = syn::parse_quote! {
            const FAMILIES: &'static [::kairos_file_family::__macro::FileFamilyDef] = &[#def];
        };
        item.items.push(const_item);
        Ok(quote! {
            #item
            #sealed
            ::kairos_file_family::__macro::inventory::submit! { #def }
            #project_asset_type_impl
        })
    } else {
        Ok(quote! {
            #item
            #sealed
            impl ::kairos_file_family::__macro::FileFamily for #self_ty {
                const FAMILIES: &'static [::kairos_file_family::__macro::FileFamilyDef] = &[#def];
            }
            ::kairos_file_family::__macro::inventory::submit! { #def }
            #project_asset_type_impl
        })
    }
}

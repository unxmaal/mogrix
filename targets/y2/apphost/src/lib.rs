pub mod adopt;
pub mod appd;
pub mod bundle;
pub mod card;
pub mod catalog;
pub mod client;
pub mod documents;
pub mod files;
mod filter;
pub mod fsys;
// A manifest is larger than clippy likes beside an empty variant in `Trust`,
// of which there are only a few at a time.
#[allow(clippy::large_enum_variant)]
pub mod inbox;
pub mod install;
pub mod keyfile;
pub mod manifest;
pub mod near;
pub mod package;
pub mod proto;
pub mod session;
pub mod spawn;
pub mod surface;
pub mod sweep;
pub mod sys;
#[cfg(feature = "testkit")]
pub mod testkit;
pub mod unpack;
pub mod users;
pub mod wire;

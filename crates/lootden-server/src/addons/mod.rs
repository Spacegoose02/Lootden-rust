//! Library add-ons: each person connects their own store accounts, and admins can switch an
//! add-on off or fill in shared values (a Steam Web API key) for everyone.
//! Port of packages/server/src/addons/registry.ts and the add-ons beside it.

pub mod accounts;
pub mod consoles;
pub mod details;
pub mod guard;
pub mod registry;
pub mod routes;
pub mod signin;
pub mod stores;
pub mod types;

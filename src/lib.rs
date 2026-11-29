//! Keeps Origin Cloud's public image families current: finds each family's
//! newest vendor build and checks that it really is the vendor's.

pub mod catalog;
pub mod check;
pub mod checksum;
pub mod fetch;
pub mod index;
pub mod published;
pub mod report;
pub mod signature;
pub mod ubuntu;

//! The virtual filesystem frontend: a FUSE mount that exposes the library through the read cache.

pub mod virtualfs;

pub use virtualfs::{
    RELOAD_SIGNAL, ReloadConfig, VirtualFSError, mount_virtualfs, reload_virtualfs, unmount_virtualfs,
    validate_virtualfs_config,
};

//! Bindings for `music_vfs::virtualfs`.
//!
//! `VirtualFS` is bound with the signatures of the `llfuse` operations that the Python
//! implementation has, so that the tests drive either implementation without a mount.

use std::sync::Arc;

use music_core::config::{Config, VirtualFSConfig, VirtualViewConfig, VirtualViewEntity};
use music_vfs::virtualfs::{self, FsError, VirtualFSError};
use pyo3::create_exception;
use pyo3::exceptions::{PyException, PyOSError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyTuple};

use crate::cache::{cache_error, config_from_py as config_without_vfs_from_py};
use crate::common::set_python_module;
use crate::config::config_error;
use crate::rule_parser::matcher_expression_from_py;
use crate::templates::path_template_triad_from_py;

create_exception!(
    _rust,
    FUSEError,
    PyException,
    "A failed filesystem operation. `errno` is its error code."
);

pub fn init(py: Python<'_>) -> PyResult<()> {
    set_python_module(&py.get_type::<FUSEError>(), "music_vfs.virtualfs")
}

/// Convert a configuration, including the virtual filesystem configuration.
fn config_from_py(c: &Bound<'_, PyAny>) -> PyResult<Config> {
    let mut config = config_without_vfs_from_py(c)?;
    let vfs = c.getattr("vfs")?;
    let views = vfs.getattr("views")?.try_iter()?.map(|view| view_from_py(&view?));
    config.vfs = VirtualFSConfig {
        mount_dir: vfs.getattr("mount_dir")?.extract()?,
        views: views.collect::<PyResult<_>>()?,
        artists_whitelist: vfs.getattr("artists_whitelist")?.extract()?,
        genres_whitelist: vfs.getattr("genres_whitelist")?.extract()?,
        descriptors_whitelist: vfs.getattr("descriptors_whitelist")?.extract()?,
        labels_whitelist: vfs.getattr("labels_whitelist")?.extract()?,
        artists_blacklist: vfs.getattr("artists_blacklist")?.extract()?,
        genres_blacklist: vfs.getattr("genres_blacklist")?.extract()?,
        descriptors_blacklist: vfs.getattr("descriptors_blacklist")?.extract()?,
        labels_blacklist: vfs.getattr("labels_blacklist")?.extract()?,
        artists_pinned: vfs.getattr("artists_pinned")?.extract()?,
        genres_pinned: vfs.getattr("genres_pinned")?.extract()?,
        descriptors_pinned: vfs.getattr("descriptors_pinned")?.extract()?,
        labels_pinned: vfs.getattr("labels_pinned")?.extract()?,
        pinned_prefix: vfs.getattr("pinned_prefix")?.extract()?,
        hide_genres_with_only_new_releases: vfs.getattr("hide_genres_with_only_new_releases")?.extract()?,
        hide_descriptors_with_only_new_releases: vfs.getattr("hide_descriptors_with_only_new_releases")?.extract()?,
        hide_labels_with_only_new_releases: vfs.getattr("hide_labels_with_only_new_releases")?.extract()?,
    };
    Ok(config)
}

fn view_from_py(view: &Bound<'_, PyAny>) -> PyResult<VirtualViewConfig> {
    let entity: String = view.getattr("entity")?.extract()?;
    let matcher = view.getattr("matcher")?;
    Ok(VirtualViewConfig {
        name: view.getattr("name")?.extract()?,
        entity: *VirtualViewEntity::ALL
            .iter()
            .find(|e| e.as_str() == entity)
            .ok_or_else(|| PyValueError::new_err(format!("Invalid view entity: {entity}")))?,
        matcher: if matcher.is_none() {
            None
        } else {
            Some(matcher_expression_from_py(&matcher)?)
        },
        path_templates: path_template_triad_from_py(&view.getattr("path_templates")?)?,
    })
}

fn fuse_error(py: Python<'_>, e: FsError) -> PyErr {
    let err = FUSEError::new_err(e.0);
    match err.value(py).setattr("errno", e.0) {
        Ok(()) => err,
        Err(e) => e,
    }
}

/// The attributes of a file, with the names of `llfuse.EntryAttributes`.
#[pyclass(module = "music_vfs.virtualfs", get_all, frozen)]
pub struct EntryAttributes {
    st_ino: u64,
    st_size: u64,
    st_mode: u32,
}

impl From<virtualfs::EntryAttributes> for EntryAttributes {
    fn from(attrs: virtualfs::EntryAttributes) -> Self {
        Self {
            st_ino: attrs.ino,
            st_size: attrs.stat.size,
            st_mode: if attrs.stat.is_dir { 0o040_755 } else { 0o100_644 },
        }
    }
}

#[pyclass(module = "music_vfs.virtualfs", unsendable)]
pub struct VirtualFS {
    fs: virtualfs::VirtualFS,
}

#[pymethods]
impl VirtualFS {
    #[new]
    fn new(config: &Bound<'_, PyAny>) -> PyResult<Self> {
        Ok(Self {
            fs: virtualfs::VirtualFS::new(Arc::new(config_from_py(config)?)),
        })
    }

    fn reload(&mut self, config: &Bound<'_, PyAny>) -> PyResult<()> {
        self.fs.reload(Arc::new(config_from_py(config)?));
        Ok(())
    }

    #[pyo3(signature = (inode, _ctx=None))]
    fn getattr(&mut self, py: Python<'_>, inode: u64, _ctx: Option<&Bound<'_, PyAny>>) -> PyResult<EntryAttributes> {
        self.fs.getattr(inode).map(Into::into).map_err(|e| fuse_error(py, e))
    }

    #[pyo3(signature = (parent_inode, name, _ctx=None))]
    fn lookup(
        &mut self,
        py: Python<'_>,
        parent_inode: u64,
        name: &[u8],
        _ctx: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<EntryAttributes> {
        let result = self.fs.lookup(parent_inode, name);
        result.map(Into::into).map_err(|e| fuse_error(py, e))
    }

    #[pyo3(signature = (inode, _ctx=None))]
    fn opendir(&mut self, py: Python<'_>, inode: u64, _ctx: Option<&Bound<'_, PyAny>>) -> PyResult<u64> {
        self.fs.opendir(inode).map_err(|e| fuse_error(py, e))
    }

    #[pyo3(signature = (fh, offset=0))]
    fn readdir<'py>(&mut self, py: Python<'py>, fh: u64, offset: usize) -> PyResult<Vec<Bound<'py, PyTuple>>> {
        let entries = self.fs.readdir(fh, offset).into_iter();
        entries
            .map(|(name, attrs, next_offset)| {
                (
                    PyBytes::new(py, name.as_bytes()),
                    EntryAttributes::from(attrs),
                    next_offset,
                )
                    .into_pyobject(py)
            })
            .collect()
    }

    fn releasedir(&mut self, fh: u64) {
        self.fs.releasedir(fh);
    }

    #[pyo3(signature = (inode, flags, _ctx=None))]
    fn open(&mut self, py: Python<'_>, inode: u64, flags: i32, _ctx: Option<&Bound<'_, PyAny>>) -> PyResult<u64> {
        self.fs.open(inode, flags).map_err(|e| fuse_error(py, e))
    }

    fn read<'py>(&mut self, py: Python<'py>, fh: u64, offset: u64, length: usize) -> PyResult<Bound<'py, PyBytes>> {
        let data = self.fs.read(fh, offset, length).map_err(|e| fuse_error(py, e))?;
        Ok(PyBytes::new(py, &data))
    }

    fn write(&mut self, py: Python<'_>, fh: u64, offset: u64, data: &[u8]) -> PyResult<usize> {
        self.fs.write(fh, offset, data).map_err(|e| fuse_error(py, e))
    }

    fn release(&mut self, py: Python<'_>, fh: u64) -> PyResult<()> {
        self.fs.release(fh).map_err(|e| fuse_error(py, e))
    }

    #[pyo3(signature = (parent_inode, name, _mode, flags, _ctx=None))]
    fn create(
        &mut self,
        py: Python<'_>,
        parent_inode: u64,
        name: &[u8],
        _mode: u32,
        flags: i32,
        _ctx: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<(u64, EntryAttributes)> {
        let result = self.fs.create(parent_inode, name, flags);
        result
            .map(|(fh, attrs)| (fh, attrs.into()))
            .map_err(|e| fuse_error(py, e))
    }

    #[pyo3(signature = (parent_inode, name, _ctx=None))]
    fn unlink(
        &mut self,
        py: Python<'_>,
        parent_inode: u64,
        name: &[u8],
        _ctx: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<()> {
        self.fs.unlink(parent_inode, name).map_err(|e| fuse_error(py, e))
    }

    #[pyo3(signature = (parent_inode, name, _mode, _ctx=None))]
    fn mkdir(
        &mut self,
        py: Python<'_>,
        parent_inode: u64,
        name: &[u8],
        _mode: u32,
        _ctx: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<EntryAttributes> {
        let result = self.fs.mkdir(parent_inode, name);
        result.map(Into::into).map_err(|e| fuse_error(py, e))
    }

    #[pyo3(signature = (parent_inode, name, _ctx=None))]
    fn rmdir(
        &mut self,
        py: Python<'_>,
        parent_inode: u64,
        name: &[u8],
        _ctx: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<()> {
        self.fs.rmdir(parent_inode, name).map_err(|e| fuse_error(py, e))
    }

    #[pyo3(signature = (old_parent_inode, old_name, new_parent_inode, new_name, _ctx=None))]
    fn rename(
        &mut self,
        py: Python<'_>,
        old_parent_inode: u64,
        old_name: &[u8],
        new_parent_inode: u64,
        new_name: &[u8],
        _ctx: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<()> {
        let result = self.fs.rename(old_parent_inode, old_name, new_parent_inode, new_name);
        result.map_err(|e| fuse_error(py, e))
    }
}

/// Mount the virtual filesystem and serve it until it is unmounted. `debug` is accepted for the
/// signature of the Python implementation: the logging level decides what is logged.
#[pyfunction]
#[pyo3(signature = (c, debug=false, *, reload_config=None))]
pub fn mount_virtualfs(c: &Bound<'_, PyAny>, debug: bool, reload_config: Option<Py<PyAny>>) -> PyResult<()> {
    let _ = debug;
    let py = c.py();
    let c = config_from_py(c)?;
    let reload_config = reload_config.map(|reload_config| -> virtualfs::ReloadConfig {
        Box::new(move || {
            Python::attach(|py| {
                let config = reload_config.call0(py).map_err(|e| e.to_string())?;
                config_from_py(config.bind(py)).map_err(|e| e.to_string())
            })
        })
    });
    py.detach(|| virtualfs::mount_virtualfs(c, reload_config))
        .map_err(|e| match e {
            VirtualFSError::Config(e) => config_error(py, e),
            VirtualFSError::Cache(e) => cache_error(py, e),
            e @ VirtualFSError::Io(_) => PyOSError::new_err(e.to_string()),
        })
}

#[pyfunction]
pub fn validate_virtualfs_config(c: &Bound<'_, PyAny>) -> PyResult<()> {
    let py = c.py();
    virtualfs::validate_virtualfs_config(&config_from_py(c)?).map_err(|e| config_error(py, e))
}

#[pyfunction]
pub fn reload_virtualfs(c: &Bound<'_, PyAny>) -> PyResult<Vec<i32>> {
    Ok(virtualfs::reload_virtualfs(&config_from_py(c)?))
}

#[pyfunction]
pub fn unmount_virtualfs(c: &Bound<'_, PyAny>) -> PyResult<()> {
    virtualfs::unmount_virtualfs(&config_from_py(c)?);
    Ok(())
}

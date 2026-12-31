//! The cover arts, which are served as they are or as thumbnails, and set from uploads.

use std::fs;
use std::io;
use std::path::Path;

use log::debug;

use super::units::file_version;
use crate::config::Config;

/// The widths of the thumbnails that are served: 64px for the rows of the tables at twice their
/// density, and 512px for the inspector.
pub const THUMBNAIL_SIZES: [u32; 2] = [64, 512];

const THUMBNAIL_QUALITY: u8 = 85;

pub struct Cover {
    pub image: Vec<u8>,
    pub content_type: &'static str,
    /// The version of the cover art, which is that of the file and not of the thumbnail.
    pub version: String,
}

/// Read a cover art, or its thumbnail if a size is given.
pub fn read_cover(c: &Config, path: &Path, size: Option<u32>) -> io::Result<Cover> {
    let version = file_version(path).ok_or(io::ErrorKind::NotFound)?;
    if let Some(size) = size
        && let Some(image) = read_thumbnail(c, path, &version, size)?
    {
        return Ok(Cover {
            image,
            content_type: "image/jpeg",
            version,
        });
    }
    Ok(Cover {
        image: fs::read(path)?,
        content_type: content_type(path),
        version,
    })
}

fn content_type(path: &Path) -> &'static str {
    let extension = path.extension().and_then(|x| x.to_str()).map(str::to_lowercase);
    match extension.as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        _ => "application/octet-stream",
    }
}

/// The thumbnail of a cover art, or None if the cover art is to be served in its place: it is no
/// larger than the thumbnail, or it is not an image that we can decode.
///
/// A thumbnail is made the first time that it is asked for and kept in the cache directory, under
/// the version of the cover art that it was made from. Like the read cache, the thumbnails can be
/// deleted at any time.
fn read_thumbnail(c: &Config, path: &Path, version: &str, size: u32) -> io::Result<Option<Vec<u8>>> {
    let dir = c.web_thumbnails_dir();
    let thumbnail_path = dir.join(format!("{version}-{size}.jpg"));
    if let Ok(thumbnail) = fs::read(&thumbnail_path) {
        return Ok(Some(thumbnail));
    }
    let thumbnail = match make_thumbnail(path, size) {
        Ok(Some(thumbnail)) => thumbnail,
        Ok(None) => return Ok(None),
        Err(e) => {
            debug!("Failed to make a thumbnail of {}: {e}", path.display());
            return Ok(None);
        }
    };
    // Two requests can make the same thumbnail at once, so each writes its own file and moves it
    // into place.
    fs::create_dir_all(&dir)?;
    let temporary = dir.join(format!(".{version}-{size}.{}.tmp", uuid::Uuid::now_v7()));
    fs::write(&temporary, &thumbnail)?;
    fs::rename(&temporary, &thumbnail_path)?;
    Ok(Some(thumbnail))
}

/// Make a square JPEG of an image, or None if the image is no larger than that.
fn make_thumbnail(path: &Path, size: u32) -> image::ImageResult<Option<Vec<u8>>> {
    let image = image::open(path)?;
    if image.width() <= size && image.height() <= size {
        return Ok(None);
    }
    let thumbnail = image
        .resize_to_fill(size, size, image::imageops::FilterType::Triangle)
        .into_rgb8();
    let mut encoded = vec![];
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, THUMBNAIL_QUALITY).encode_image(&thumbnail)?;
    Ok(Some(encoded))
}

/// The extension of the file for an uploaded cover art, or None if its content type is not one that
/// can be uploaded.
pub fn upload_extension(content_type: &str) -> Option<&'static str> {
    match content_type {
        "image/jpeg" => Some("jpg"),
        "image/png" => Some("png"),
        _ => None,
    }
}

/// Call `set` with a file that holds an uploaded cover art, since the library takes cover arts as
/// files. The caller holds the write lock, so there is one upload at a time.
pub fn with_upload<T>(c: &Config, extension: &str, image: &[u8], set: impl FnOnce(&Path) -> T) -> io::Result<T> {
    let path = c.cache_dir.join(format!("web-upload.{extension}"));
    fs::write(&path, image)?;
    let result = set(&path);
    if let Err(e) = fs::remove_file(&path) {
        debug!("Failed to remove the uploaded cover art {}: {e}", path.display());
    }
    Ok(result)
}

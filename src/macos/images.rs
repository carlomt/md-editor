//! Loads the images of the documents, from disk or from the internet.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::time::SystemTime;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::NSImage;
use objc2_foundation::{
    NSData, NSError, NSOperationQueue, NSString, NSURL, NSURLResponse, NSURLSession,
    NSURLSessionConfiguration, NSUserDefaults, ns_string,
};

use super::document::restyle_documents;
use crate::export::local_path;

struct Entry {
    /// `None` if it is still loading, or if it is not an image.
    image: Option<Retained<NSImage>>,
    /// Date of a file, to notice when it changes.
    modified: Option<SystemTime>,
}

thread_local! {
    static CACHE: RefCell<HashMap<String, Entry>> = RefCell::default();
    static GENERATION: Cell<u64> = const { Cell::new(0) };
    static SESSION: OnceCell<Retained<NSURLSession>> = const { OnceCell::new() };
}

/// Changes whenever an image does.
pub fn generation() -> u64 {
    GENERATION.get()
}

/// Whether images can be downloaded: it tells the server that the document is
/// being read, so it can be turned off.
pub fn remote_allowed() -> bool {
    !NSUserDefaults::standardUserDefaults().boolForKey(ns_string!("BlockRemoteImages"))
}

pub fn set_remote_allowed(allowed: bool) {
    NSUserDefaults::standardUserDefaults()
        .setBool_forKey(!allowed, ns_string!("BlockRemoteImages"));
    CACHE.with_borrow_mut(HashMap::clear);
    GENERATION.set(generation() + 1);
}

/// Forgets what could not be loaded, to try again.
pub fn retry() {
    CACHE.with_borrow_mut(|cache| cache.retain(|_, entry| entry.image.is_some()));
}

/// The image at an address, as written in a document in `folder`. If it has to
/// be downloaded, the documents are updated when it arrives.
pub fn find(url: &str, folder: Option<&Path>, mtm: MainThreadMarker) -> Option<Retained<NSImage>> {
    if url.starts_with("https://") || url.starts_with("http://") {
        return remote(url, mtm);
    }
    let path = local_path(folder, url)?;
    let modified = path.metadata().and_then(|m| m.modified()).ok();
    let key = path.to_string_lossy().into_owned();
    let known = CACHE.with_borrow(|cache| {
        let entry = cache.get(&key)?;
        (entry.modified == modified).then(|| entry.image.clone())
    });
    if let Some(image) = known {
        return image;
    }
    let image = modified
        .and_then(|_| NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(&key)))
        .filter(|image| image.isValid());
    store(key, image.clone(), modified);
    image
}

fn store(key: String, image: Option<Retained<NSImage>>, modified: Option<SystemTime>) {
    CACHE.with_borrow_mut(|cache| cache.insert(key, Entry { image, modified }));
    GENERATION.set(generation() + 1);
}

fn remote(url: &str, _mtm: MainThreadMarker) -> Option<Retained<NSImage>> {
    let known = CACHE.with_borrow(|cache| cache.get(url).map(|entry| entry.image.clone()));
    if let Some(image) = known {
        return image;
    }
    if !remote_allowed() {
        return None;
    }
    let address = NSURL::URLWithString(&NSString::from_str(url))?;
    CACHE.with_borrow_mut(|cache| {
        let loading = Entry {
            image: None,
            modified: None,
        };
        cache.insert(url.to_string(), loading)
    });
    let key = url.to_string();
    let done = RcBlock::new(
        move |data: *mut NSData, _response: *mut NSURLResponse, _error: *mut NSError| {
            // The session delivers its results on the main queue.
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            // SAFETY: valid data or null, as documented.
            let image = unsafe { data.as_ref() }
                .and_then(|data| NSImage::initWithData(NSImage::alloc(), data))
                .filter(|image| image.isValid());
            if image.is_some() {
                store(key.clone(), image, None);
                restyle_documents(mtm);
            }
        },
    );
    SESSION.with(|session| {
        let session = session.get_or_init(|| {
            // SAFETY: there is no delegate, and the main queue always exists.
            unsafe {
                NSURLSession::sessionWithConfiguration_delegate_delegateQueue(
                    &NSURLSessionConfiguration::ephemeralSessionConfiguration(),
                    None,
                    Some(&NSOperationQueue::mainQueue()),
                )
            }
        });
        // SAFETY: the block has the documented type and runs on this thread.
        unsafe {
            session
                .dataTaskWithURL_completionHandler(&address, &done)
                .resume();
        }
    });
    None
}

/// Size of an image in points, reduced to fit in a width.
pub fn fit(image: &NSImage, limit: f64) -> (u32, u32) {
    let size = image.size();
    let scale = (limit / size.width.max(1.0)).min(1.0);
    let round = |x: f64| (x * scale).round().clamp(1.0, 10_000.0) as u32;
    (round(size.width), round(size.height))
}

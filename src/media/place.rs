//! The town and country a photo was taken in, from its GPS position
//! (macOS's geocoder, which asks Apple). Answers are kept for nearby
//! positions, and asked for one at a time, as Apple asks.
//!
//! CLGeocoder is deprecated in macOS 26 in favour of MapKit, but works;
//! MapKit's request needs macOS 26, which forkz does not require.
#![allow(deprecated)]

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::AnyThread;
use objc2_core_location::{CLGeocoder, CLLocation, CLPlacemark};
use objc2_foundation::{NSArray, NSError};

use super::format::Fields;

/// Answers by position (rounded to about a kilometre), and when the last
/// question was asked.
static KNOWN: Mutex<Option<Known>> = Mutex::new(None);

type Known = (HashMap<(i64, i64), Option<Fields>>, Option<Instant>);

fn key(latitude: f64, longitude: f64) -> (i64, i64) {
    ((latitude * 100.0).round() as i64, (longitude * 100.0).round() as i64)
}

/// city, region, country, and place (the most precise name) for a
/// position. Call from a background thread: the answer comes on the main
/// thread.
pub fn look_up(latitude: f64, longitude: f64) -> Option<Fields> {
    let id = key(latitude, longitude);
    {
        let mut known = KNOWN.lock().ok()?;
        let (answers, last) = known.get_or_insert_with(Default::default);
        if let Some(answer) = answers.get(&id) {
            return answer.clone();
        }
        // About one question a second.
        if let Some(last) = last {
            let wait = Duration::from_millis(1100).saturating_sub(last.elapsed());
            std::thread::sleep(wait);
        }
        *last = Some(Instant::now());
    }
    let (reply, answer) = std::sync::mpsc::channel::<Option<Fields>>();
    let handler = RcBlock::new(move |placemarks: *mut NSArray<CLPlacemark>, _error: *mut NSError| {
        // SAFETY: the geocoder passes a valid array, or null.
        let first = unsafe { placemarks.as_ref() }.and_then(|list| list.firstObject());
        let fields = first.map(|placemark| {
            let mut fields = Fields::new();
            let mut set = |name: &str, value: Option<objc2::rc::Retained<objc2_foundation::NSString>>| {
                if let Some(value) = value.map(|v| v.to_string()).filter(|v| !v.is_empty()) {
                    fields.insert(name.to_string(), value);
                }
            };
            set("city", unsafe { placemark.locality() });
            set("region", unsafe { placemark.administrativeArea() });
            set("country", unsafe { placemark.country() });
            let place = unsafe { placemark.locality() }.or_else(|| unsafe { placemark.name() });
            set("place", place);
            fields
        });
        let _ = reply.send(fields);
    });
    let location = unsafe { CLLocation::initWithLatitude_longitude(CLLocation::alloc(), latitude, longitude) };
    let geocoder = unsafe { CLGeocoder::new() };
    unsafe { geocoder.reverseGeocodeLocation_completionHandler(&location, RcBlock::as_ptr(&handler)) };
    let fields = answer.recv_timeout(Duration::from_secs(15)).ok().flatten();
    if let Ok(mut known) = KNOWN.lock()
        && let Some((answers, _)) = known.as_mut()
    {
        answers.insert(id, fields.clone());
    }
    fields
}

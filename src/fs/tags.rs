//! Finder tags: names and their colors. macOS keeps them in a file's
//! `com.apple.metadata:_kMDItemUserTags` extended attribute, as a property
//! list of strings such as "Work\n4" (the number is the color).

use std::ffi::CString;
use std::path::Path;

use objc2::rc::Retained;
use objc2_foundation::{NSArray, NSData, NSPropertyListFormat, NSPropertyListSerialization, NSString, NSURL};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    pub name: String,
    /// Finder's color number: 0 none, 1 gray, 2 green, 3 purple, 4 blue,
    /// 5 yellow, 6 red, 7 orange.
    pub color: u8,
}

/// Finder's color tags, in its order.
pub const COLORS: [(&str, u8); 7] =
    [("Red", 6), ("Orange", 7), ("Yellow", 5), ("Green", 2), ("Blue", 4), ("Purple", 3), ("Gray", 1)];

const ATTRIBUTE: &str = "com.apple.metadata:_kMDItemUserTags";

/// The tags Finder lists in its sidebar and Tags settings (its favorites),
/// without the color names ("Grey" is Finder's spelling of Gray).
pub fn finder_tag_names() -> Vec<String> {
    use objc2_foundation::NSUserDefaults;
    let defaults = NSUserDefaults::standardUserDefaults();
    let Some(finder) = defaults.persistentDomainForName(&NSString::from_str("com.apple.finder")) else {
        return Vec::new();
    };
    let Some(list) = finder.objectForKey(&NSString::from_str("FavoriteTagNames")) else { return Vec::new() };
    let Some(list) = list.downcast_ref::<NSArray>() else { return Vec::new() };
    list.iter()
        .filter_map(|name| name.downcast_ref::<NSString>().map(|n| n.to_string()))
        .filter(|name| !name.is_empty() && name != "Grey" && !COLORS.iter().any(|(c, _)| c == name))
        .collect()
}

/// The tags of a file (none if it has none or they cannot be read).
pub fn read(path: &Path) -> Vec<Tag> {
    let Ok(file) = CString::new(path.as_os_str().as_encoded_bytes()) else { return Vec::new() };
    let Ok(name) = CString::new(ATTRIBUTE) else { return Vec::new() };
    // SAFETY: getxattr with a null buffer returns the size; then fills ours.
    let size =
        unsafe { libc::getxattr(file.as_ptr(), name.as_ptr(), std::ptr::null_mut(), 0, 0, libc::XATTR_NOFOLLOW) };
    if size <= 0 {
        return Vec::new();
    }
    let mut buffer = vec![0u8; size as usize];
    let read = unsafe {
        libc::getxattr(file.as_ptr(), name.as_ptr(), buffer.as_mut_ptr().cast(), buffer.len(), 0, libc::XATTR_NOFOLLOW)
    };
    if read <= 0 {
        return Vec::new();
    }
    buffer.truncate(read as usize);
    parse(&buffer)
}

/// The tags in the attribute's property list.
fn parse(bytes: &[u8]) -> Vec<Tag> {
    let data = NSData::with_bytes(bytes);
    let mut format = NSPropertyListFormat::BinaryFormat_v1_0;
    let Ok(list) = (unsafe {
        NSPropertyListSerialization::propertyListWithData_options_format_error(
            &data,
            objc2_foundation::NSPropertyListMutabilityOptions::Immutable,
            &mut format,
        )
    }) else {
        return Vec::new();
    };
    let Ok(array) = list.downcast::<NSArray>() else { return Vec::new() };
    array
        .iter()
        .filter_map(|item| item.downcast::<NSString>().ok())
        .map(|text| {
            let text = text.to_string();
            let (name, color) = match text.rsplit_once('\n') {
                Some((name, color)) => (name.to_string(), color.trim().parse().unwrap_or(0)),
                None => (text, 0),
            };
            // A color tag stored without its color (set by another tool, or
            // on a Mac whose Finder has not set up its tags) still has it.
            let color = if color == 0 { COLORS.iter().find(|(n, _)| *n == name).map_or(0, |c| c.1) } else { color };
            Tag { name, color }
        })
        .collect()
}

/// Replaces a file's tags. Finder's color names (and tags Finder already
/// knows) get their colors.
pub fn set(path: &Path, names: &[String]) -> Result<(), String> {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    let names: Vec<Retained<NSString>> = names.iter().map(|t| NSString::from_str(t)).collect();
    let array = NSArray::from_retained_slice(&names);
    let key = unsafe { objc2_foundation::NSURLTagNamesKey };
    unsafe { url.setResourceValue_forKey_error(Some(&array), key) }.map_err(|e| e.localizedDescription().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_names_without_a_stored_color() {
        let list = |items: &[&str]| {
            let strings: Vec<Retained<NSString>> = items.iter().map(|t| NSString::from_str(t)).collect();
            let array = NSArray::from_retained_slice(&strings);
            let data = unsafe {
                NSPropertyListSerialization::dataWithPropertyList_format_options_error(
                    &array,
                    NSPropertyListFormat::BinaryFormat_v1_0,
                    0,
                )
            }
            .unwrap();
            data.to_vec()
        };
        let tags = parse(&list(&["Red\n0", "Blue", "Work\n4", "Custom\n0"]));
        let summary: Vec<(&str, u8)> = tags.iter().map(|t| (t.name.as_str(), t.color)).collect();
        assert_eq!(summary, [("Red", 6), ("Blue", 4), ("Work", 4), ("Custom", 0)]);
    }

    #[test]
    fn set_and_read_with_colors() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "x").unwrap();
        assert!(read(&file).is_empty());
        set(&file, &["Red".into(), "Blue".into(), "Project X".into()]).unwrap();
        let tags = read(&file);
        let summary: Vec<(&str, u8)> = tags.iter().map(|t| (t.name.as_str(), t.color)).collect();
        assert_eq!(summary[..2], [("Red", 6), ("Blue", 4)]);
        assert_eq!(summary[2].0, "Project X");
        set(&file, &[]).unwrap();
        assert!(read(&file).is_empty());
    }
}

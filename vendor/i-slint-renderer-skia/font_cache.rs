// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use clru::CLruCache;
use i_slint_common::sharedfontique::HashedBlob;
use i_slint_core::textlayout::sharedparley::{fontique, parley};
use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::num::NonZeroUsize;

const FONT_CACHE_CAPACITY: NonZeroUsize = NonZeroUsize::new(64).unwrap();

pub struct FontCache {
    font_mgr: skia_safe::FontMgr,
    // Use HashedBlob in key to keep strong reference to font data blob,
    // preventing eviction from fontique's shared cache (see commit 30a03cf).
    // The u64 is a hash of variation settings (0 for base typefaces).
    fonts: CLruCache<(HashedBlob, u32, u64), Option<skia_safe::Typeface>>,
}

impl Default for FontCache {
    fn default() -> Self {
        Self { font_mgr: skia_safe::FontMgr::new(), fonts: CLruCache::new(FONT_CACHE_CAPACITY) }
    }
}

impl FontCache {
    pub fn font_with_variations(
        &mut self,
        font: &parley::FontData,
        synthesis: &fontique::Synthesis,
    ) -> Option<skia_safe::Typeface> {
        let variation_settings = synthesis.variation_settings();

        let mut variations_hash = 0u64;
        if !variation_settings.is_empty() {
            let mut hasher = DefaultHasher::new();
            for &(tag, value) in variation_settings {
                tag.to_be_bytes().hash(&mut hasher);
                value.to_bits().hash(&mut hasher);
            }
            variations_hash = hasher.finish();
        }

        let key = (font.data.clone().into(), font.index, variations_hash);

        if let Some(cached) = self.fonts.get(&key) {
            return cached.clone();
        }

        let mut typeface = self.load_typeface_internal(font);

        if !variation_settings.is_empty() {
            typeface = typeface.and_then(|base| {
                let coords: Vec<skia_safe::font_arguments::variation_position::Coordinate> =
                    variation_settings
                        .iter()
                        .map(|&(tag, value)| {
                            skia_safe::font_arguments::variation_position::Coordinate {
                                axis: skia_safe::FourByteTag::new(u32::from_be_bytes(
                                    tag.to_be_bytes(),
                                )),
                                value,
                            }
                        })
                        .collect();
                let position =
                    skia_safe::font_arguments::VariationPosition { coordinates: &coords };
                let args = skia_safe::FontArguments::new().set_variation_design_position(position);
                base.clone_with_arguments(&args).or(Some(base))
            });
        }

        self.fonts.put(key, typeface.clone());
        typeface
    }

    fn load_typeface_internal(&self, font: &parley::FontData) -> Option<skia_safe::Typeface> {
        let typeface = self.font_mgr.new_from_data(
            skia_safe::Data::new_with_owner(font.data.clone()),
            if font.index > 0 { Some(font.index as _) } else { None },
        );

        // Due to  https://issues.skia.org/issues/310510989, fonts from true type collections
        // with an index > 0 fail to load on macOS. As a workaround, we manually extract the font from the
        // collection and load it as a single font.
        #[cfg(target_vendor = "apple")]
        if font.index > 0
            && typeface.is_none()
            && let Some(typeface) = read_fonts::CollectionRef::new(font.data.as_ref())
                .ok()
                .and_then(|ttc| ttc.get(font.index).ok())
                .and_then(|ttf| {
                    #[cfg(target_os = "macos")]
                    if let Some(face) = installed_face(&ttf) {
                        return Some(face);
                    }
                    let new_ttf = write_fonts::FontBuilder::new().copy_missing_tables(ttf).build();
                    self.font_mgr.new_from_data(skia_safe::Data::new_with_owner(new_ttf), None)
                })
        {
            return Some(typeface);
        }

        typeface
    }
}

// Core Text may substitute a different face. Reuse an installed font only if its
// PostScript name and complete OpenType header match the requested TTC member.
#[cfg(target_os = "macos")]
fn installed_face(member: &read_fonts::FontRef<'_>) -> Option<skia_safe::Typeface> {
    use i_slint_common::sharedfontique::skrifa::{MetadataProvider, string::StringId};
    use objc2_core_foundation::CFString;
    use objc2_core_text::CTFont;

    let name = member.localized_strings(StringId::POSTSCRIPT_NAME).english_or_first()?.to_string();
    if name.is_empty() || name.starts_with('.') {
        return None;
    }
    let header = member.table_data(read_fonts::types::Tag::new(b"head"))?;
    // SAFETY: null means no transform. The retained font lives through the call
    // and Skia retains its own reference on success.
    let face = unsafe {
        let font = CTFont::with_name(&CFString::from_str(&name), 0., std::ptr::null());
        skia_safe::Typeface::from_ct_font(std::ptr::from_ref(&*font).cast())?
    };
    (face.post_script_name()? == name
        && face.copy_table_data(u32::from_be_bytes(*b"head"))?.as_bytes() == header.as_bytes())
        .then_some(face)
}

thread_local! {
    pub static FONT_CACHE: RefCell<FontCache> = RefCell::new(Default::default())
}

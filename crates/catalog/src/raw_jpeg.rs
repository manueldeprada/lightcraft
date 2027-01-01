//! RAW+JPEG pairs: a raw and the JPEG (or HEIF) the camera wrote next to it, shown as one photo.
//!
//! A camera set to RAW+JPEG writes `DSC_0001.NEF` and `DSC_0001.JPG` side by side. Imported as
//! they are, the library shows every picture twice. [`Catalog::raw_jpeg_pairs`] finds those pairs
//! and [`Catalog::raw_jpeg_stack_ops`] puts each into a collapsed stack of exactly the two files,
//! the raw on top, so the grid shows one photo and the JPEG is one click away (expand the stack).
//! Stacks are ordinary catalog data, so pairing is undoable, journaled and survives a crash like
//! any other edit, needs no new op, and Ungroup Stack takes it apart again. Such a stack notes the pair it was made for
//! ([`crate::Stack::pair`]), so it stays that pair when the capture time of one file is corrected. A stack without the
//! note (grouped by hand) is a pair only while the two are dated as one shot, and Delete takes both of its files only
//! where the whole rule below finds the pair ([`Catalog::raw_jpeg_pairs_going_whole`]).
//!
//! The pair rule: both files are in the same folder, have the same file name without the
//! extension (letter case ignored: `dsc_0001.nef` pairs with `DSC_0001.JPG`), and the group of
//! library photos with that name holds exactly one raw and exactly one JPEG/HEIF. Two JPEGs
//! (`.JPG` and `.jpeg`) or two raws (a NEF and a DNG made from it) are ambiguous and stay apart,
//! also when one of them is already in a stack. The two must also be dated within 2 s of each other: unrelated files of one
//! name, copied from two cards into one folder, are not a pair. Other files with the name (a TIFF edited in
//! another app) don't stop the pair and stay outside it. The stem is everything before the last
//! `.`, so `IMG_1.edit.jpg` has the stem `img_1.edit` and does not pair with `IMG_1.NEF`. Stems
//! are compared after [`str::to_lowercase`] only: no Unicode normalisation, so an NFC and an NFD
//! spelling of the same accented name are two names. Photos in Recently Deleted, virtual copies,
//! demo photos and photos only browsed in Local never pair, and a pair one of whose photos is
//! already in a stack is left alone: also a pair that was stacked before a second JPEG or raw of
//! its name was imported, as an import takes no stack apart.
//!
//! A pair can also be made by hand ([`Catalog::hand_pairs`]), for files the rule does not find: a scanned negative's TIFF
//! and the HEIF made from it, under two names and dated weeks apart. Such a pair is noted as made by hand
//! ([`RawJpegPair::by_hand`]). It is a pair while its stack holds just the two, whatever their names, folders and dates,
//! and Keep RAW+JPEG Pairs Stacked, which is about the pairs the rule finds, leaves it alone.

use std::collections::{HashMap, HashSet};

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};

use crate::local::folder_of;
use crate::{Catalog, MediaKind, Op, Photo, PhotoId, Stack};

/// One RAW+JPEG pair. `jpeg` may also be a HEIF (`.heic`, `.heif`, `.hif`) the camera wrote
/// instead of a JPEG.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RawJpegPair {
    /// The raw. In a pair made by hand, the photo the JPEG or HEIF was made from, of any kind: a TIFF, say.
    pub raw: PhotoId,
    pub jpeg: PhotoId,
    /// Somebody paired the two by hand ([`Catalog::hand_pairs`]); the rule was not asked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_hand: bool,
}

impl RawJpegPair {
    /// The pair as a stack, top first: the raw, unless the raw can only be shown from its embedded
    /// preview (`preview_only`, e.g. a Nikon High Efficiency NEF this build does not decode). Then
    /// the camera's full-size JPEG is the better photo to look at and edit, and goes on top. The file the user edited is
    /// their version of the picture and goes on top either way; when they edited both, the raw does. (In a pair made by
    /// hand, a photo that is no raw is shown whole, and goes on top as a raw that develops does.)
    pub fn stack_order(&self, cat: &Catalog) -> [PhotoId; 2] {
        let jpeg_edited = cat.photo(self.jpeg).is_some_and(|p| p.is_edited());
        let whole = |p: &Photo| p.kind != MediaKind::Raw || p.develops_raw();
        let raw_first = cat.photo(self.raw).is_some_and(|p| p.is_edited() || whole(p) && !jpeg_edited);
        if raw_first { [self.raw, self.jpeg] } else { [self.jpeg, self.raw] }
    }
}

/// File extensions (lower case) of the rendered companions a camera writes next to a raw (`.hif`:
/// the HEIF of Nikon, Canon and Sony cameras).
const COMPANION_EXTENSIONS: [&str; 5] = ["jpg", "jpeg", "heic", "heif", "hif"];

/// Above this many stems asked about, the catalog scan looks each photo's stem up in a set (one
/// lower-cased copy per photo); below it, it compares against the few stems without allocating.
const FEW_STEMS: usize = 32;

/// A file name's stem and extension as written (`None` without an extension or a stem).
fn split_name(file_name: &str) -> Option<(&str, &str)> {
    let (stem, ext) = file_name.rsplit_once('.')?;
    if stem.is_empty() || ext.is_empty() { None } else { Some((stem, ext)) }
}

/// A file name's stem and extension, both lower case (`None` without an extension or a stem).
pub fn stem_and_extension(file_name: &str) -> Option<(String, String)> {
    let (stem, ext) = split_name(file_name)?;
    Some((stem.to_lowercase(), ext.to_lowercase()))
}

/// Whether `p` is a JPEG or HEIF a camera could have written next to a raw.
pub fn is_companion(p: &Photo) -> bool {
    p.kind == MediaKind::Image && split_name(&p.file_name).is_some_and(|(_, ext)| COMPANION_EXTENSIONS.iter().any(|c| ext.eq_ignore_ascii_case(c)))
}

/// Whether `p` may be one half of a pair at all: a raw or a companion, in the library (not only
/// browsed in Local), not in Recently Deleted, not a virtual copy, and backed by a file.
fn may_pair(p: &Photo) -> bool {
    !p.deleted && !p.local && p.copy_of.is_none() && matches!(p.source, crate::Source::File { .. }) && (p.kind == MediaKind::Raw || is_companion(p))
}

/// Whether `p` may be one half of a pair made by hand: a picture of any kind, in the library (not only browsed in
/// Local), not in Recently Deleted, not a virtual copy, and backed by a file.
fn may_pair_by_hand(p: &Photo) -> bool {
    let picture = matches!(p.kind, MediaKind::Raw | MediaKind::Image);
    picture && !p.deleted && !p.local && p.copy_of.is_none() && matches!(p.source, crate::Source::File { .. })
}

/// Seconds apart two files of one shot may be dated (a file that states no capture time is dated by its file).
const SAME_SHOT_SECONDS: i64 = 2;

/// Whether `a` and `b` can be two files of one shot: two cameras' or two cards' `DSC_0001`, copied into one folder, were
/// not taken at one moment. `None` when one is not dated, which says nothing against it.
fn same_shot(a: &Photo, b: &Photo) -> Option<bool> {
    let at = |p: &Photo| p.captured.as_deref().and_then(|c| c.get(..19)).and_then(|c| NaiveDateTime::parse_from_str(c, "%Y-%m-%dT%H:%M:%S").ok());
    Some((at(a)? - at(b)?).num_seconds().abs() <= SAME_SHOT_SECONDS)
}

/// The key two photos must share to pair: the photo's folder and its file name's stem (lower
/// case). `None` for photos that never pair.
fn pair_key(p: &Photo) -> Option<(String, String)> {
    if !may_pair(p) {
        return None;
    }
    folder_and_stem(p)
}

/// The folder `p` is in and its file name's stem (lower case).
fn folder_and_stem(p: &Photo) -> Option<(String, String)> {
    let folder = match &p.source {
        // (a `\\` in a Unix path is a character of a name: `/a\\b/X.NEF` is not beside `/a/b/X.JPG`)
        crate::Source::File { path } if !cfg!(windows) && path.starts_with('/') && path.contains('\\') => {
            crate::query::folder_key(&path.rsplit_once('/')?.0.replace('\\', "\0"))
        }
        _ => folder_of(p)?,
    };
    // the stored path's own file name: a copy is catalogued under its new name
    let (stem, _) = stem_and_extension(&p.file_name)?;
    Some((folder, stem))
}

/// Whether a photo's stem is one of `stems` (lower case), cheaply: the scan runs over the whole
/// catalog for every import batch, so a photo whose stem can't match costs no allocation.
fn stem_wanted(file_name: &str, stems: &HashSet<String>, few: &[&str]) -> bool {
    let Some((stem, _)) = split_name(file_name) else { return false };
    if stems.len() > FEW_STEMS || !stem.is_ascii() {
        return stems.contains(&stem.to_lowercase());
    }
    few.iter().any(|w| w.len() == stem.len() && stem.eq_ignore_ascii_case(w))
}

impl Catalog {
    /// The RAW+JPEG pairs that have at least one member in `ids` (see the module docs for the
    /// rule). The partner may be any photo of the catalog, so a pair whose files arrived in two
    /// import batches, or a JPEG imported next to a raw already in the library, is found too. In
    /// the order of `ids`; each pair once. Returns at once when no photo in `ids` is a raw or a
    /// companion; otherwise one pass over the catalog that only looks closer at photos with a
    /// stem asked about.
    pub fn raw_jpeg_pairs(&self, ids: &[PhotoId]) -> Vec<RawJpegPair> {
        let stacked = self.stack_index();
        let mut pairs = self.raw_jpeg_pairs_stacked_or_not(ids);
        pairs.retain(|p| !stacked.contains_key(&p.raw) && !stacked.contains_key(&p.jpeg));
        pairs
    }

    /// [`Catalog::raw_jpeg_pairs`], with the pairs whose photos are in a stack too, and the pairs made by hand. A photo
    /// paired by hand is in that pair alone: the rule does not pair it with another photo of its name.
    pub fn raw_jpeg_pairs_stacked_or_not(&self, ids: &[PhotoId]) -> Vec<RawJpegPair> {
        let by_hand: HashMap<PhotoId, RawJpegPair> = ids.iter().filter_map(|id| Some((*id, self.hand_pair_stack(*id)?))).collect();
        let found = |id: &&PhotoId| !by_hand.contains_key(id);
        let wanted: HashSet<(String, String)> = ids.iter().filter(found).filter_map(|id| self.photos.get(id)).filter_map(|p| pair_key(p)).collect();
        if wanted.is_empty() && by_hand.is_empty() {
            return Vec::new();
        }
        let stems: HashSet<String> = wanted.iter().map(|(_, s)| s.clone()).collect();
        let few: Vec<&str> = stems.iter().map(String::as_str).collect();
        // key → (raws, companions), over every library photo with the key: stacked ones included,
        // so a stacked second JPEG still makes the name ambiguous
        let mut groups: HashMap<(String, String), (Vec<PhotoId>, Vec<PhotoId>)> = HashMap::new();
        for p in self.photos.values() {
            if !may_pair(p) || !stem_wanted(&p.file_name, &stems, &few) {
                continue;
            }
            let Some(key) = pair_key(p).filter(|k| wanted.contains(k)) else { continue };
            let g = groups.entry(key).or_default();
            if p.kind == MediaKind::Raw { g.0.push(p.id) } else { g.1.push(p.id) }
        }
        let mut seen: HashSet<PhotoId> = HashSet::new();
        let mut out = Vec::new();
        for id in ids {
            if let Some(pair) = by_hand.get(id) {
                if seen.insert(pair.raw) {
                    out.push(*pair);
                }
                continue;
            }
            let Some(key) = self.photos.get(id).and_then(|p| pair_key(p)) else { continue };
            let Some((raws, jpegs)) = groups.get(&key) else { continue };
            if let ([raw], [jpeg]) = (raws.as_slice(), jpegs.as_slice())
                && self.one_shot(RawJpegPair { raw: *raw, jpeg: *jpeg, by_hand: false })
                && self.hand_pair_stack(*raw).is_none()
                && self.hand_pair_stack(*jpeg).is_none()
                && seen.insert(*raw)
            {
                out.push(RawJpegPair { raw: *raw, jpeg: *jpeg, by_hand: false });
            }
        }
        out
    }

    /// Whether the two are dated as one shot, or were when LightCraft stacked them: a capture time corrected since on one of
    /// them doesn't part them.
    fn one_shot(&self, pair: RawJpegPair) -> bool {
        self.stack_of(pair.raw).is_some_and(|s| s.pair == Some(pair)) || self.dated_as_one_shot(pair).unwrap_or(true)
    }

    fn dated_as_one_shot(&self, pair: RawJpegPair) -> Option<bool> {
        same_shot(self.photos.get(&pair.raw)?, self.photos.get(&pair.jpeg)?)
    }

    /// Ops that stack each pair (collapsed, top as [`RawJpegPair::stack_order`] says). Pairs whose
    /// photos are already stacked are left alone. Empty when there is nothing to do.
    pub fn raw_jpeg_stack_ops(&mut self, pairs: &[RawJpegPair]) -> Vec<Op> {
        let mut ops = Vec::new();
        for pair in pairs {
            if self.stack_of(pair.raw).is_some() || self.stack_of(pair.jpeg).is_some() {
                continue;
            }
            let photos = pair.stack_order(self).to_vec();
            ops.push(Op::AddStack { stack: Stack { id: self.alloc_stack_id(), photos, collapsed: true, pair: Some(*pair) } });
        }
        ops
    }

    /// The pairs to make by hand of `ids`, in their order. Two photos are a pair when just one of them is a JPEG or HEIF:
    /// nothing else is asked, as somebody chose the two. Of more photos, a JPEG or HEIF pairs with the one other photo
    /// of its folder that has its name, or a name that one of the two goes on from after a character that is no letter
    /// or digit (`shot1.heic` with `shot1-scan.tif`, not with `shot10-scan.tif`). Where two photos fit, or
    /// the one that fits also fits another JPEG or HEIF, none is paired. Left alone: a video, a virtual copy, a photo in
    /// Recently Deleted or only browsed in Local, a photo stacked with any photo but the one it would pair with, and two
    /// that are a pair already.
    pub fn hand_pairs(&self, ids: &[PhotoId]) -> Vec<RawJpegPair> {
        let mut chosen = HashSet::new();
        let photos: Vec<&Photo> = ids.iter().filter(|id| chosen.insert(**id)).filter_map(|id| self.photos.get(id).map(|p| &**p)).collect();
        let (jpegs, others): (Vec<&Photo>, Vec<&Photo>) = photos.iter().copied().filter(|p| may_pair_by_hand(p)).partition(|p| is_companion(p));
        let pair = |raw: &Photo, jpeg: &Photo| RawJpegPair { raw: raw.id, jpeg: jpeg.id, by_hand: true };
        let mut pairs = Vec::new();
        if chosen.len() == 2 {
            if let ([raw], [jpeg]) = (others.as_slice(), jpegs.as_slice()) {
                pairs.push(pair(raw, jpeg));
            }
        } else {
            // by folder and stem, and for a stem by what it may go on from (`a_b-c`: `a` and `a_b`)
            let names = |side: &[&Photo]| {
                let mut names: HashMap<(String, String), Vec<PhotoId>> = HashMap::new();
                side.iter().filter_map(|p| Some((folder_and_stem(p)?, p.id))).for_each(|(name, id)| names.entry(name).or_default().push(id));
                names
            };
            let heads = |stem: &str| -> Vec<String> {
                let cuts = stem.char_indices().filter(|(at, c)| *at > 0 && !c.is_alphanumeric()).map(|(at, _)| at);
                cuts.chain([stem.len()]).filter_map(|at| stem.get(..at)).map(str::to_string).collect()
            };
            let (raw_names, jpeg_names) = (names(&others), names(&jpegs));
            // (jpeg, raw) of every two that fit, each once
            let mut fits: HashSet<(PhotoId, PhotoId)> = HashSet::new();
            for (this, that, jpeg_first) in [(&jpeg_names, &raw_names, true), (&raw_names, &jpeg_names, false)] {
                for ((folder, stem), here) in this {
                    for there in heads(stem).into_iter().filter_map(|head| that.get(&(folder.clone(), head))) {
                        let both = here.iter().flat_map(|a| there.iter().map(move |b| if jpeg_first { (*a, *b) } else { (*b, *a) }));
                        fits.extend(both);
                    }
                }
            }
            let mut times: HashMap<PhotoId, usize> = HashMap::new();
            fits.iter().flat_map(|(jpeg, raw)| [jpeg, raw]).for_each(|id| *times.entry(*id).or_default() += 1);
            let alone = |id: &PhotoId| times.get(id) == Some(&1);
            let partner: HashMap<PhotoId, PhotoId> = fits.iter().filter(|(jpeg, raw)| alone(jpeg) && alone(raw)).copied().collect();
            let photo = |id: &PhotoId| self.photos.get(id).map(|p| &**p);
            pairs.extend(jpegs.iter().filter_map(|jpeg| Some(pair(photo(partner.get(&jpeg.id)?)?, jpeg))));
        }
        let free = |id: PhotoId, with: PhotoId| self.stack_of(id).is_none_or(|s| s.photos.len() == 2 && s.photos.contains(&with));
        pairs.retain(|p| free(p.raw, p.jpeg) && free(p.jpeg, p.raw) && self.raw_jpeg_pair_stack(p.raw).is_none());
        pairs
    }

    /// Ops that stack each pair of [`Catalog::hand_pairs`] (collapsed, top as [`RawJpegPair::stack_order`] says) and note
    /// it as made by hand. A stack of just the two is made anew with the note. Empty when there is nothing to do.
    pub fn hand_pair_ops(&mut self, pairs: &[RawJpegPair]) -> Vec<Op> {
        let mut ops = Vec::new();
        for pair in pairs {
            let mut theirs: Vec<crate::StackId> = [pair.raw, pair.jpeg].iter().filter_map(|id| self.stack_of(*id)).map(|s| s.id).collect();
            theirs.dedup();
            ops.extend(theirs.into_iter().map(|id| Op::RemoveStack { id }));
            let photos = pair.stack_order(self).to_vec();
            ops.push(Op::AddStack { stack: Stack { id: self.alloc_stack_id(), photos, collapsed: true, pair: Some(*pair) } });
        }
        ops
    }

    /// The pair made by hand that `photo`'s stack is: the stack notes it and holds just its two photos, both still
    /// pictures of the library.
    fn hand_pair_stack(&self, photo: PhotoId) -> Option<RawJpegPair> {
        let st = self.stack_of(photo)?;
        let pair = st.pair.filter(|pair| pair.by_hand)?;
        let just_them = st.photos.len() == 2 && st.photos.contains(&pair.raw) && st.photos.contains(&pair.jpeg) && pair.raw != pair.jpeg;
        let both = [pair.raw, pair.jpeg].iter().all(|id| self.photos.get(id).is_some_and(|p| may_pair_by_hand(p)));
        (just_them && both).then_some(pair)
    }

    /// The RAW+JPEG pair a stack of exactly two photos is: one raw and one companion with the same
    /// folder and stem, stacked as a pair by LightCraft or dated as one shot, or two photos paired by hand (`None` for
    /// any other stack). Before a file goes because of the other one, ask [`Catalog::raw_jpeg_pairs_going_whole`].
    pub fn raw_jpeg_pair_stack(&self, photo: PhotoId) -> Option<RawJpegPair> {
        if let Some(pair) = self.hand_pair_stack(photo) {
            return Some(pair);
        }
        let st = self.stack_of(photo)?;
        let [a, b] = st.photos.as_slice() else { return None };
        let (pa, pb) = (self.photos.get(a)?, self.photos.get(b)?);
        if pair_key(pa)? != pair_key(pb)? {
            return None;
        }
        let pair = match (pa.kind == MediaKind::Raw, pb.kind == MediaKind::Raw) {
            (true, false) => RawJpegPair { raw: *a, jpeg: *b, by_hand: false },
            (false, true) => RawJpegPair { raw: *b, jpeg: *a, by_hand: false },
            _ => return None,
        };
        self.one_shot(pair).then_some(pair)
    }

    /// The pairs that go whole when a photo of `ids` is deleted, as the grid shows only one of the two: those in a
    /// collapsed stack of just them. One that LightCraft did not stack must also be a pair by the whole rule, as another raw
    /// or JPEG of the name leaves open which two belong together, and both files must be dated. By each of their photos.
    pub fn raw_jpeg_pairs_going_whole(&self, ids: &[PhotoId]) -> HashMap<PhotoId, RawJpegPair> {
        let collapsed = ids.iter().filter_map(|id| self.stack_of(*id)).filter(|s| s.collapsed);
        let (noted, other): (Vec<_>, Vec<_>) =
            collapsed.filter_map(|s| Some((s.pair, self.raw_jpeg_pair_stack(s.top())?))).partition(|(noted, pair)| *noted == Some(*pair));
        let other: HashSet<RawJpegPair> = other.into_iter().map(|(_, pair)| pair).collect();
        let raws: Vec<PhotoId> = other.iter().map(|pair| pair.raw).collect();
        let found =
            self.raw_jpeg_pairs_stacked_or_not(&raws).into_iter().filter(|pair| other.contains(pair) && self.dated_as_one_shot(*pair) == Some(true));
        noted.into_iter().map(|(_, pair)| pair).chain(found).flat_map(|pair| [(pair.raw, pair), (pair.jpeg, pair)]).collect()
    }

    /// The photo the grid shows for `p`: the other one of its RAW+JPEG pair, when that is on top of their collapsed stack.
    /// The pair is one photo then, so a filter asks about the one on top: a rated and edited raw isn't found among the
    /// unrated or unedited photos by the JPEG under it.
    pub fn stands_for<'a>(&'a self, p: &'a Photo) -> &'a Photo {
        let Some(stack) = self.stack_of(p.id).filter(|s| s.collapsed && s.top() != p.id) else { return p };
        self.raw_jpeg_pair_stack(p.id).and_then(|_| self.photos.get(&stack.top())).map_or(p, |top| top)
    }

    /// Add the other photo of each collapsed stack of two in `ids`, which may be a RAW+JPEG pair: what is asked about one
    /// is answered by the other ([`Catalog::stands_for`]). Also when the two are no pair now: `ids` changed, and a rename or
    /// a move may be what ended the pair.
    pub(crate) fn with_pair_partners(&self, ids: &mut Vec<PhotoId>) {
        let stacks = ids.iter().filter_map(|id| self.stack_of(*id)).filter(|s| s.collapsed && s.photos.len() == 2);
        let partners: Vec<PhotoId> = stacks.flat_map(|s| s.photos.iter().copied()).collect();
        ids.extend(partners);
    }

    /// The stacked RAW+JPEG pairs ([`Catalog::raw_jpeg_pair_stack`]) that are pairs no more once `relinks`
    /// ([`Op::Relink`]) are applied, each once. A pair made by hand does not go by names and folders, and stays one.
    pub fn raw_jpeg_pairs_parted_by(&self, relinks: &[Op]) -> Vec<RawJpegPair> {
        let mut pairs: HashMap<PhotoId, RawJpegPair> = HashMap::new();
        let mut moved: HashMap<PhotoId, Photo> = HashMap::new();
        for op in relinks {
            let Op::Relink { id, file_name, source, .. } = op else { continue };
            let (Some(pair), Some(p)) = (self.raw_jpeg_pair_stack(*id).filter(|pair| !pair.by_hand), self.photos.get(id)) else { continue };
            let mut p = Photo::clone(p);
            p.file_name.clone_from(file_name);
            p.source = source.clone();
            moved.insert(*id, p);
            pairs.insert(pair.raw, pair);
        }
        let key = |id: PhotoId| moved.get(&id).map_or_else(|| self.photo(id).and_then(|p| pair_key(p)), pair_key);
        pairs.into_values().filter(|pair| key(pair.raw).is_none_or(|k| key(pair.jpeg) != Some(k))).collect()
    }

    /// Ops that take every RAW+JPEG pair's stack apart ([`Catalog::raw_jpeg_pair_stack`]); a stack with any other photo
    /// in it stays, and so does a pair made by hand.
    pub fn raw_jpeg_unstack_ops(&self) -> Vec<Op> {
        let found = |s: &&Stack| self.raw_jpeg_pair_stack(s.top()).is_some_and(|pair| !pair.by_hand);
        self.stacks.values().filter(found).map(|s| Op::RemoveStack { id: s.id }).collect()
    }

    /// After `photos` were re-probed (a raw now decodes, or only shows its preview): ops that put the
    /// right photo on top of their RAW+JPEG pair stacks again ([`RawJpegPair::stack_order`]). Only
    /// stacks of exactly such a pair are touched; one whose top already is the right one is not.
    pub fn raw_jpeg_retop_ops(&self, photos: &[PhotoId]) -> Vec<Op> {
        let mut done = HashSet::new();
        let mut ops = Vec::new();
        for id in photos {
            let Some(pair) = self.raw_jpeg_pair_stack(*id) else { continue };
            if !done.insert(pair.raw) {
                continue;
            }
            let [top, _] = pair.stack_order(self);
            ops.extend(self.set_top_ops(top));
        }
        ops
    }
}

use crate::config::{Record, ReplayCfg, Scale};
use crate::mem;
use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy)]
pub struct Bx {
    pub kind: [u8; 4],
    pub start: usize,
    pub body: usize,
    pub end: usize,
}

fn r32(d: &[u8], o: usize) -> u32 {
    d.get(o..)
        .and_then(|s| s.first_chunk::<4>())
        .map_or(0, |b| u32::from_be_bytes(*b))
}

fn r64(d: &[u8], o: usize) -> u64 {
    d.get(o..)
        .and_then(|s| s.first_chunk::<8>())
        .map_or(0, |b| u64::from_be_bytes(*b))
}

fn w32(d: &mut [u8], o: usize, v: u32) {
    if let Some(s) = d.get_mut(o..).and_then(|s| s.first_chunk_mut::<4>()) {
        *s = v.to_be_bytes();
    }
}

fn w64(d: &mut [u8], o: usize, v: u64) {
    if let Some(s) = d.get_mut(o..).and_then(|s| s.first_chunk_mut::<8>()) {
        *s = v.to_be_bytes();
    }
}

pub fn boxes(d: &[u8], from: usize, to: usize) -> Vec<Bx> {
    let to = to.min(d.len());
    let mut v = Vec::new();
    let mut p = from;
    while p + 8 <= to {
        let kind = [d[p + 4], d[p + 5], d[p + 6], d[p + 7]];
        let (hdr, size) = match r32(d, p) {
            1 if p + 16 <= to => (16, usize::try_from(r64(d, p + 8)).unwrap_or(usize::MAX)),
            1 => break,
            0 => (8, to - p),
            n => (8, n as usize),
        };
        let Some(end) = p.checked_add(size).filter(|&e| size >= hdr && e <= to) else {
            break;
        };
        v.push(Bx {
            kind,
            start: p,
            body: p + hdr,
            end,
        });
        p = end;
    }
    v
}

fn kids(d: &[u8], b: &Bx, kind: &[u8; 4]) -> Vec<Bx> {
    boxes(d, b.body, b.end)
        .into_iter()
        .filter(|c| &c.kind == kind)
        .collect()
}

fn find(d: &[u8], b: &Bx, kind: &[u8; 4]) -> Option<Bx> {
    kids(d, b, kind).into_iter().next()
}

#[derive(Debug, Clone)]
pub struct Track {
    pub id: u32,
    pub scale: u32,
    pub video: bool,
    pub flags: u32,
    pub dur: u32,
}

pub fn parse_init(d: &[u8]) -> Vec<Track> {
    let top = boxes(d, 0, d.len());
    let Some(moov) = top.iter().find(|b| &b.kind == b"moov") else {
        return Vec::new();
    };
    let v1 = |b: &Bx| d.get(b.body) == Some(&1);
    let mut v = Vec::new();
    for trak in kids(d, moov, b"trak") {
        let Some(mdia) = find(d, &trak, b"mdia") else {
            continue;
        };
        let (Some(tkhd), Some(mdhd), Some(hdlr)) = (
            find(d, &trak, b"tkhd"),
            find(d, &mdia, b"mdhd"),
            find(d, &mdia, b"hdlr"),
        ) else {
            continue;
        };
        v.push(Track {
            id: r32(d, tkhd.body + if v1(&tkhd) { 20 } else { 12 }),
            scale: r32(d, mdhd.body + if v1(&mdhd) { 20 } else { 12 }),
            video: d
                .get(hdlr.body + 8..hdlr.body + 12)
                .is_some_and(|s| s == b"vide"),
            flags: 0,
            dur: 0,
        });
    }
    if let Some(mvex) = find(d, moov, b"mvex") {
        for trex in kids(d, &mvex, b"trex") {
            let id = r32(d, trex.body + 4);
            if let Some(t) = v.iter_mut().find(|t| t.id == id) {
                t.dur = r32(d, trex.body + 12);
                t.flags = r32(d, trex.body + 20);
            }
        }
    }
    v
}

struct Tfhd {
    flags: u32,
    id: u32,
    bdo: Option<usize>,
    dur: Option<u32>,
    def: Option<u32>,
}

struct Traf {
    tfhd: Tfhd,
    tfdt: Option<Bx>,
    trun: Vec<Bx>,
}

fn trafs(m: &[u8]) -> Vec<Traf> {
    let top = boxes(m, 0, m.len());
    let Some(moof) = top.iter().find(|b| &b.kind == b"moof") else {
        return Vec::new();
    };
    kids(m, moof, b"traf")
        .iter()
        .filter_map(|t| traf_of(m, t))
        .collect()
}

fn traf_of(m: &[u8], t: &Bx) -> Option<Traf> {
    let h = find(m, t, b"tfhd")?;
    let flags = r32(m, h.body) & 0xff_ffff;
    let mut o = h.body + 8;
    let mut bdo = None;
    if flags & 1 != 0 {
        bdo = Some(o);
        o += 8;
    }
    if flags & 2 != 0 {
        o += 4;
    }
    let mut dur = None;
    if flags & 8 != 0 {
        dur = Some(r32(m, o));
        o += 4;
    }
    if flags & 0x10 != 0 {
        o += 4;
    }
    let def = (flags & 0x20 != 0).then(|| r32(m, o));
    Some(Traf {
        tfhd: Tfhd {
            flags,
            id: r32(m, h.body + 4),
            bdo,
            dur,
            def,
        },
        tfdt: find(m, t, b"tfdt"),
        trun: kids(m, t, b"trun"),
    })
}

fn mk(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    [
        &((body.len() + 8) as u32).to_be_bytes()[..],
        &kind[..],
        body,
    ]
    .concat()
}

fn normalize(m: &[u8], tracks: &[Track], time: &mut Vec<(u32, u64)>, pos: u64) -> Vec<u8> {
    let top = boxes(m, 0, m.len());
    let Some(moof) = top.iter().find(|b| &b.kind == b"moof") else {
        return m.to_vec();
    };
    let mut body = Vec::new();
    let mut rel: Vec<i64> = Vec::new();
    for c in boxes(m, moof.body, moof.end) {
        let raw = &m[c.start..c.end];
        let Some(tk) = (&c.kind == b"traf").then(|| traf_of(m, &c)).flatten() else {
            body.extend_from_slice(raw);
            continue;
        };
        let id = tk.tfhd.id;
        if !time.iter().any(|t| t.0 == id) {
            time.push((id, 0));
        }
        let slot = time.iter_mut().find(|t| t.0 == id).unwrap();
        if let Some(f) = &tk.tfdt {
            slot.1 = tfdt_get(m, f);
        }
        let at = slot.1;
        if let Some(x) = tracks.iter().find(|x| x.id == id) {
            slot.1 += traf_ticks(m, &tk, x);
        }
        let base = tk.tfhd.bdo.map_or(pos, |o| r64(m, o));
        for r in &tk.trun {
            if r32(m, r.body) & 1 != 0 {
                rel.push(base as i64 - pos as i64 + i64::from(r32(m, r.body + 8) as i32));
            }
        }
        let mut t = Vec::new();
        for k in boxes(m, c.body, c.end) {
            let kraw = &m[k.start..k.end];
            if &k.kind == b"tfhd" {
                let flags = (tk.tfhd.flags & !1) | 0x20000;
                let skip = tk.tfhd.bdo.map_or(0, |_| 8);
                if k.end < k.body + 8 + skip {
                    continue;
                }
                let mut h = vec![m[k.body]];
                h.extend_from_slice(&flags.to_be_bytes()[1..]);
                h.extend_from_slice(&m[k.body + 4..k.body + 8]);
                h.extend_from_slice(&m[k.body + 8 + skip..k.end]);
                t.extend(mk(b"tfhd", &h));
                if tk.tfdt.is_none() {
                    let d = [&[1u8, 0, 0, 0][..], &at.to_be_bytes()].concat();
                    t.extend(mk(b"tfdt", &d));
                }
            } else {
                t.extend_from_slice(kraw);
            }
        }
        body.extend(mk(b"traf", &t));
    }
    let mut out = mk(b"moof", &body);
    let grow = out.len() as i64 - m.len() as i64;
    let mut rel = rel.into_iter();
    for t in trafs(&out) {
        for r in &t.trun {
            if r32(&out, r.body) & 1 != 0
                && let Some(v) = rel.next()
            {
                w32(&mut out, r.body + 8, (v + grow) as i32 as u32);
            }
        }
    }
    out
}

fn first_flags(m: &[u8], t: &Traf, tr: &Track) -> u32 {
    let def = t.tfhd.def.unwrap_or(tr.flags);
    let Some(r) = t.trun.first() else {
        return def;
    };
    let f = r32(m, r.body) & 0xff_ffff;
    let mut o = r.body + 8;
    if f & 1 != 0 {
        o += 4;
    }
    if f & 4 != 0 {
        return r32(m, o);
    }
    if f & 0x400 != 0 {
        return r32(
            m,
            o + 4 * usize::from(f & 0x100 != 0) + 4 * usize::from(f & 0x200 != 0),
        );
    }
    def
}

fn traf_ticks(m: &[u8], t: &Traf, tr: &Track) -> u64 {
    t.trun
        .iter()
        .map(|r| {
            let f = r32(m, r.body) & 0xff_ffff;
            let count = r32(m, r.body + 4);
            if f & 0x100 == 0 {
                return u64::from(count) * u64::from(t.tfhd.dur.unwrap_or(tr.dur));
            }
            let size = 4
                * (usize::from(f & 0x100 != 0)
                    + usize::from(f & 0x200 != 0)
                    + usize::from(f & 0x400 != 0)
                    + usize::from(f & 0x800 != 0));
            let o = r.body + 8 + 4 * usize::from(f & 1 != 0) + 4 * usize::from(f & 4 != 0);
            let fit = r.end.saturating_sub(o) / size;
            (0..(count as usize).min(fit))
                .map(|i| u64::from(r32(m, o + i * size)))
                .sum::<u64>()
        })
        .sum()
}

fn video_of<'a>(tracks: &'a [Track], t: &Traf) -> Option<&'a Track> {
    tracks.iter().find(|x| x.id == t.tfhd.id && x.video)
}

pub fn video_key(m: &[u8], tracks: &[Track]) -> bool {
    trafs(m)
        .iter()
        .any(|t| video_of(tracks, t).is_some_and(|x| (first_flags(m, t, x) & 0x1_0000) == 0))
}

fn tfdt_get(m: &[u8], b: &Bx) -> u64 {
    if m.get(b.body) == Some(&1) {
        r64(m, b.body + 4)
    } else {
        u64::from(r32(m, b.body + 4))
    }
}

fn tfdt_set(m: &mut [u8], b: &Bx, v: u64) {
    if m.get(b.body) == Some(&1) {
        w64(m, b.body + 4, v);
    } else {
        w32(m, b.body + 4, u32::try_from(v).unwrap_or(u32::MAX));
    }
}

pub fn video_time(m: &[u8], tracks: &[Track]) -> Option<(u64, u32)> {
    trafs(m).iter().find_map(|t| {
        let x = video_of(tracks, t)?;
        Some((tfdt_get(m, t.tfdt.as_ref()?), x.scale))
    })
}

pub fn patch(m: &mut [u8], tracks: &[Track], base: Option<(u64, u32)>, dropped: u64) {
    for t in trafs(m) {
        if let (Some((b, bs)), Some(f), Some(x)) =
            (base, t.tfdt, tracks.iter().find(|x| x.id == t.tfhd.id))
            && bs > 0
        {
            let sub = (u128::from(b) * u128::from(x.scale) + u128::from(bs) / 2) / u128::from(bs);
            let sub = u64::try_from(sub).unwrap_or(u64::MAX);
            tfdt_set(m, &f, tfdt_get(m, &f).saturating_sub(sub));
        }
        if let Some(o) = t.tfhd.bdo {
            w64(m, o, r64(m, o).saturating_sub(dropped));
        }
    }
}

#[derive(Debug)]
pub struct Info {
    pub traf: usize,
    pub key: bool,
    pub tfdt: bool,
    pub tfhd: Vec<u32>,
    pub trun: Vec<u32>,
    pub ids: Vec<u32>,
    pub video: bool,
    pub ms: u64,
}

pub fn info(m: &[u8], tracks: &[Track]) -> Info {
    let list = trafs(m);
    let ms = list
        .iter()
        .find_map(|t| {
            let x = video_of(tracks, t)?;
            Some(traf_ticks(m, t, x) * 1000 / u64::from(x.scale.max(1)))
        })
        .unwrap_or(0);
    Info {
        traf: list.len(),
        key: video_key(m, tracks),
        tfdt: list.iter().all(|t| t.tfdt.is_some()),
        tfhd: list.iter().map(|t| t.tfhd.flags).collect(),
        trun: list
            .iter()
            .flat_map(|t| t.trun.iter().map(|r| r32(m, r.body) & 0xff_ffff))
            .collect(),
        ids: list.iter().map(|t| t.tfhd.id).collect(),
        video: list.iter().any(|t| video_of(tracks, t).is_some()),
        ms,
    }
}

#[derive(Clone)]
pub struct Fragment {
    pub moof: Vec<u8>,
    pub mdat: Arc<Pieces>,
    pub at: Instant,
    pub video_key: bool,
}

impl Fragment {
    fn len(&self) -> usize {
        self.moof.len() + self.mdat.len
    }
}

pub struct Snapshot {
    pub init: Vec<u8>,
    pub frags: Vec<Fragment>,
}

impl Snapshot {
    pub fn write_to(self, w: &mut impl Write) -> io::Result<u64> {
        w.write_all(&self.init)?;
        let mut n = self.init.len() as u64;
        for f in &self.frags {
            w.write_all(&f.moof)?;
            for p in &f.mdat.list {
                w.write_all(&p.data)?;
            }
            n += f.len() as u64;
        }
        Ok(n)
    }
}

const PIECE: usize = 64 << 10;

/// Pieces of [`PIECE`] bytes taken from the system beforehand, so that nobody else can take them
/// in the middle of a game.
struct Pool {
    free: Vec<Vec<u8>>,
    /// Pieces handed out beyond the reserve; as many are given back to the system later.
    extra: usize,
}

type Home = Arc<Mutex<Pool>>;

fn pool(home: &Home) -> MutexGuard<'_, Pool> {
    home.lock().unwrap_or_else(|e| e.into_inner())
}

fn piece() -> Option<Vec<u8>> {
    let mut v = Vec::new();
    v.try_reserve_exact(PIECE).ok().map(|()| v)
}

struct Piece {
    data: Vec<u8>,
    home: Option<Home>,
}

impl Drop for Piece {
    fn drop(&mut self) {
        if let Some(home) = &self.home {
            let mut data = std::mem::take(&mut self.data);
            let mut p = pool(home);
            if p.extra > 0 {
                p.extra -= 1;
            } else {
                data.clear();
                p.free.push(data);
            }
        }
    }
}

/// Bytes of a fragment cut into pieces.
pub struct Pieces {
    list: Vec<Piece>,
    len: usize,
}

pub struct Ring {
    home: Option<Home>,
    /// A fragment was lost: the next ones make no picture until a key frame.
    gap: bool,
    seconds: u32,
    max_bytes: usize,
    init: Vec<u8>,
    tracks: Vec<Track>,
    buf: Vec<u8>,
    base: u64,
    live: bool,
    pending: Option<Vec<u8>>,
    time: Vec<(u32, u64)>,
    frags: VecDeque<Fragment>,
    bytes: usize,
    evicted: u64,
}

impl Ring {
    pub fn new(seconds: u32, max_bytes: usize) -> Self {
        Self {
            home: None,
            gap: false,
            seconds,
            max_bytes,
            init: Vec::new(),
            tracks: Vec::new(),
            buf: Vec::new(),
            base: 0,
            live: false,
            pending: None,
            time: Vec::new(),
            frags: VecDeque::new(),
            bytes: 0,
            evicted: 0,
        }
    }

    pub fn clear(&mut self) {
        let home = self.home.take();
        *self = Self::new(self.seconds, self.max_bytes);
        self.home = home;
    }

    /// Takes `bytes` from the system now for fragments of the last `seconds`. `false`: it could
    /// not, and nothing is held.
    pub fn reserve(&mut self, seconds: u32, bytes: usize) -> bool {
        let n = bytes.div_ceil(PIECE);
        let taken = mem::soft(|| {
            let mut free = Vec::new();
            free.try_reserve_exact(n).ok()?;
            for _ in 0..n {
                free.push(piece()?);
            }
            Some(free)
        });
        let Some(free) = taken else {
            return false;
        };
        self.seconds = seconds;
        self.home = Some(Arc::new(Mutex::new(Pool { free, extra: 0 })));
        true
    }

    /// A copy of `self.buf[..end]`; the oldest fragments make room for it.
    fn store(&mut self, end: usize) -> Option<Pieces> {
        let n = end.div_ceil(PIECE);
        if let Some(home) = self.home.clone() {
            // A fragment that is being saved frees nothing yet, so it stays.
            while pool(&home).free.len() < n
                && self
                    .frags
                    .front()
                    .is_some_and(|f| Arc::strong_count(&f.mdat) == 1)
            {
                self.drop_oldest();
            }
        }
        let mut list = Vec::with_capacity(n);
        for part in self.buf[..end].chunks(PIECE) {
            let held = self.home.as_ref().and_then(|h| pool(h).free.pop());
            let mut data = match held {
                Some(v) => v,
                None => {
                    let v = mem::soft(piece)?;
                    if let Some(h) = &self.home {
                        pool(h).extra += 1;
                    }
                    v
                }
            };
            data.extend_from_slice(part);
            list.push(Piece {
                data,
                home: self.home.clone(),
            });
        }
        Some(Pieces { list, len: end })
    }

    fn drop_oldest(&mut self) {
        if let Some(f) = self.frags.pop_front() {
            self.bytes -= f.len();
            self.evicted += f.len() as u64;
        }
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// `false`: the stream lost its shape and the buffered bytes were dropped; start over.
    pub fn write(&mut self, mut pos: u64, mut bytes: &[u8], now: Instant) -> bool {
        if pos < self.base {
            let n = usize::try_from(self.base - pos)
                .unwrap_or(usize::MAX)
                .min(bytes.len());
            self.patch_init(pos as usize, &bytes[..n]);
            bytes = &bytes[n..];
            pos += n as u64;
        }
        if bytes.is_empty() {
            return true;
        }
        let Some(end) = usize::try_from(pos - self.base)
            .ok()
            .filter(|off| *off <= self.buf.len() + (1 << 20))
            .and_then(|off| off.checked_add(bytes.len()))
            .filter(|end| *end <= self.max_bytes.max(64 << 20))
        else {
            self.buf.clear();
            return false;
        };
        let off = end - bytes.len();
        if end > self.buf.len() {
            let more = end - self.buf.len();
            if mem::soft(|| self.buf.try_reserve_exact(more)).is_err() {
                self.buf.clear();
                return false;
            }
            self.buf.resize(end, 0);
        }
        self.buf[off..end].copy_from_slice(bytes);
        self.drain(now);
        true
    }

    fn patch_init(&mut self, pos: usize, b: &[u8]) {
        if pos >= self.init.len() {
            return;
        }
        let n = b.len().min(self.init.len() - pos);
        self.init[pos..pos + n].copy_from_slice(&b[..n]);
        self.tracks = parse_init(&self.init);
    }

    fn drain(&mut self, now: Instant) {
        while let Some(b) = boxes(&self.buf, 0, self.buf.len()).first().copied() {
            let at = self.base;
            self.base += b.end as u64;
            match (&b.kind, self.live) {
                (b"moof", _) => {
                    if !self.live {
                        self.live = true;
                        self.tracks = parse_init(&self.init);
                    }
                    self.pending = Some(normalize(
                        &self.buf[..b.end],
                        &self.tracks,
                        &mut self.time,
                        at,
                    ));
                }
                (b"mdat", true) => {
                    let moof = self.pending.take();
                    let key = moof.as_ref().is_some_and(|m| video_key(m, &self.tracks));
                    // Without memory for one fragment the ring goes on from the next key frame.
                    let mdat = if self.gap && !key {
                        None
                    } else {
                        self.store(b.end)
                    };
                    self.gap = mdat.is_none();
                    if let (Some(moof), Some(mdat)) = (moof, mdat) {
                        let f = Fragment {
                            video_key: key,
                            moof,
                            mdat: Arc::new(mdat),
                            at: now,
                        };
                        self.bytes += f.len();
                        self.frags.push_back(f);
                        self.evict(now);
                    }
                }
                (_, false) => self.init.extend_from_slice(&self.buf[..b.end]),
                _ => {}
            }
            self.buf.drain(..b.end);
        }
    }

    fn evict(&mut self, now: Instant) {
        let keep = Duration::from_secs(u64::from(self.seconds) + 1);
        while let Some(f) = self.frags.front() {
            let old = now.saturating_duration_since(f.at) > keep;
            if !(old || (self.bytes > self.max_bytes && self.frags.len() > 1)) {
                break;
            }
            self.drop_oldest();
        }
    }

    pub fn snapshot(&self) -> Option<Snapshot> {
        let i = self.frags.iter().position(|f| f.video_key)?;
        let dropped = self.evicted
            + self
                .frags
                .iter()
                .take(i)
                .map(|f| f.len() as u64)
                .sum::<u64>();
        let base = self
            .frags
            .iter()
            .skip(i)
            .flat_map(|f| {
                trafs(&f.moof)
                    .into_iter()
                    .filter_map(|t| {
                        let x = self.tracks.iter().find(|x| x.id == t.tfhd.id)?;
                        Some((tfdt_get(&f.moof, t.tfdt.as_ref()?), x.scale))
                    })
                    .collect::<Vec<_>>()
            })
            .filter(|(_, s)| *s > 0)
            .min_by_key(|(t, s)| (u128::from(*t) << 32) / u128::from(*s));
        let frags = self
            .frags
            .iter()
            .skip(i)
            .map(|f| {
                let mut moof = f.moof.clone();
                patch(&mut moof, &self.tracks, base, dropped);
                Fragment {
                    moof,
                    mdat: f.mdat.clone(),
                    at: f.at,
                    video_key: f.video_key,
                }
            })
            .collect();
        Some(Snapshot {
            init: self.init.clone(),
            frags,
        })
    }
}

/// Bytes a second of the replay of a `w`×`h` screen takes.
pub fn replay_rate((w, h): (u32, u32), rec: &Record, fps: u32) -> u64 {
    let (w, h) = out_size(w, h, rec.scale);
    let busy = u64::from(fps.min(60) + fps.saturating_sub(60) / 2);
    let bits = ((u64::from(w) * u64::from(h) * busy) << rec.quality.min(2)) / 10;
    if rec.video_mbps > 0 {
        u64::from(rec.video_mbps.min(200)) * 125_000
    } else {
        bits.clamp(500_000, 80_000_000) / 8
    }
}

/// What a replay takes from the system when it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fit {
    pub bytes: u64,
    pub seconds: u32,
    /// Free memory cut it, not the limit of the settings.
    pub short: bool,
    /// Bytes a second it was counted for.
    pub rate: u64,
}

/// Kept for games and everything else.
const OTHERS: u64 = 384 << 20;

/// What a replay of `seconds` holds: bitrate runs over its average, and the last piece of every
/// fragment is half empty.
fn held(rate: u64, seconds: u64) -> u64 {
    (rate + rate / 10 + PIECE as u64) * seconds
}

/// Free memory without which no replay starts.
pub fn replay_least(rate: u64) -> u64 {
    OTHERS + held(rate, 15)
}

/// Memory for `rep` at `rate` bytes a second when `free` bytes are left in the system; `None`:
/// not even 15 seconds fit.
pub fn replay_fit(rate: u64, rep: &ReplayCfg, free: u64) -> Option<Fit> {
    let asked = rate;
    let rate = held(rate, 1);
    let cap = u64::from(rep.max_mb.clamp(16, 4096)) << 20;
    let wanted = u64::from(rep.seconds.clamp(15, 1800));
    let seconds = wanted.min((cap / rate).max(1));
    let usable = free.saturating_sub(OTHERS);
    let (seconds, short) = match usable / rate {
        n if n >= seconds => (seconds, false),
        n if n >= 60 => (n / 60 * 60, true),
        n if n >= 15 => (n / 15 * 15, true),
        _ => return None,
    };
    Some(Fit {
        bytes: (seconds * rate).min(cap),
        seconds: seconds as u32,
        short,
        rate: asked,
    })
}

pub fn out_size(w: u32, h: u32, s: Scale) -> (u32, u32) {
    let (w, h) = scaled(w, h, s);
    let (long, short) = (w.max(h), w.min(h));
    if long <= 4096 && short <= 2304 {
        return (w, h);
    }
    let k = (4096.0 / f64::from(long)).min(2304.0 / f64::from(short));
    (
        ((f64::from(w) * k) as u32) & !1,
        ((f64::from(h) * k) as u32) & !1,
    )
}

fn scaled(w: u32, h: u32, s: Scale) -> (u32, u32) {
    let target = match s {
        Scale::Source => return (w & !1, h & !1),
        Scale::Half => return ((w / 2) & !1, (h / 2) & !1),
        Scale::P2160 => 2160,
        Scale::P1440 => 1440,
        Scale::P1080 => 1080,
        Scale::P720 => 720,
    };
    if h <= target {
        return (w & !1, h & !1);
    }
    let nw = (u64::from(w) * u64::from(target) / u64::from(h)) as u32;
    (nw & !1, target & !1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cat(p: &[&[u8]]) -> Vec<u8> {
        p.concat()
    }

    fn bx(k: &[u8; 4], body: &[u8]) -> Vec<u8> {
        cat(&[&((body.len() + 8) as u32).to_be_bytes(), k, body])
    }

    fn moov(t: &[(u32, u32, &[u8; 4], u32)]) -> Vec<u8> {
        let mut traks = Vec::new();
        let mut trex = Vec::new();
        for &(id, scale, h, fl) in t {
            let tkhd = bx(b"tkhd", &cat(&[&[0; 12], &id.to_be_bytes(), &[0; 4]]));
            let mdhd = bx(b"mdhd", &cat(&[&[0; 12], &scale.to_be_bytes(), &[0; 4]]));
            let hdlr = bx(b"hdlr", &cat(&[&[0; 8], h, &[0; 12]]));
            let mdia = bx(b"mdia", &cat(&[&mdhd, &hdlr]));
            traks.extend(bx(b"trak", &cat(&[&tkhd, &mdia])));
            trex.extend(bx(
                b"trex",
                &cat(&[
                    &[0; 4],
                    &id.to_be_bytes(),
                    &1u32.to_be_bytes(),
                    &3000u32.to_be_bytes(),
                    &[0; 4],
                    &fl.to_be_bytes(),
                ]),
            ));
        }
        bx(b"moov", &cat(&[&traks, &bx(b"mvex", &trex)]))
    }

    fn head() -> Vec<u8> {
        cat(&[&bx(b"ftyp", b"isom\0\0\0\0"), &moov(&TRACKS)])
    }

    const TRACKS: [(u32, u32, &[u8; 4], u32); 2] = [(1, 90000, b"vide", 0), (2, 48000, b"soun", 0)];

    fn tfhd(id: u32, flags: u32, extra: &[u8]) -> Vec<u8> {
        bx(
            b"tfhd",
            &cat(&[&flags.to_be_bytes(), &id.to_be_bytes(), extra]),
        )
    }

    fn tfdt0(t: u32) -> Vec<u8> {
        bx(b"tfdt", &cat(&[&[0; 4], &t.to_be_bytes()]))
    }

    fn tfdt1(t: u64) -> Vec<u8> {
        bx(b"tfdt", &cat(&[&[1, 0, 0, 0], &t.to_be_bytes()]))
    }

    fn trun(flags: u32, count: u32, extra: &[u8]) -> Vec<u8> {
        bx(
            b"trun",
            &cat(&[&flags.to_be_bytes(), &count.to_be_bytes(), extra]),
        )
    }

    fn traf(parts: &[Vec<u8>]) -> Vec<u8> {
        bx(b"traf", &parts.concat())
    }

    fn moof(trafs: &[Vec<u8>]) -> Vec<u8> {
        bx(b"moof", &cat(&[&bx(b"mfhd", &[0; 8]), &trafs.concat()]))
    }

    fn key_of(
        trex: u32,
        tfhd_flags: u32,
        tfhd_extra: &[u8],
        trun_flags: u32,
        extra: &[u8],
    ) -> bool {
        let tracks = parse_init(&moov(&[(1, 90000, b"vide", trex), (2, 48000, b"soun", 0)]));
        let m = moof(&[traf(&[
            tfhd(1, tfhd_flags, tfhd_extra),
            tfdt0(0),
            trun(trun_flags, 1, extra),
        ])]);
        video_key(&m, &tracks)
    }

    fn vfrag(t: u32, key: bool) -> Vec<u8> {
        let first: u32 = if key { 0 } else { 0x1_0000 };
        let m = moof(&[traf(&[
            tfhd(1, 0, &[]),
            tfdt0(t),
            trun(4, 1, &first.to_be_bytes()),
        ])]);
        cat(&[&m, &bx(b"mdat", &[7; 20])])
    }

    fn feed(r: &mut Ring, pos: &mut u64, d: &[u8], at: Instant) {
        r.write(*pos, d, at);
        *pos += d.len() as u64;
    }

    fn time_of(f: &Fragment) -> u64 {
        let t = trafs(&f.moof);
        tfdt_get(&f.moof, t[0].tfdt.as_ref().unwrap())
    }

    #[test]
    fn walks_top_level_boxes() {
        let big = cat(&[
            &1u32.to_be_bytes(),
            b"free",
            &19u64.to_be_bytes(),
            &[1, 2, 3],
        ]);
        let d = cat(&[&bx(b"ftyp", b"abcd"), &big, &bx(b"moof", &[]), &[0, 0, 1]]);
        let v = boxes(&d, 0, d.len());
        let kinds: Vec<_> = v.iter().map(|b| b.kind).collect();
        assert_eq!(kinds, [*b"ftyp", *b"free", *b"moof"]);
        assert_eq!((v[1].start, v[1].body, v[1].end), (12, 28, 31));
        assert_eq!(v[2].end, d.len() - 3);
    }

    #[test]
    fn parses_init() {
        let t = parse_init(&head());
        assert_eq!(t.len(), 2);
        assert_eq!(
            (t[0].id, t[0].scale, t[0].video, t[0].dur),
            (1, 90000, true, 3000)
        );
        assert_eq!((t[1].id, t[1].scale, t[1].video), (2, 48000, false));
    }

    #[test]
    fn key_from_first_sample_flags() {
        assert!(key_of(0x1_0000, 0, &[], 4, &0u32.to_be_bytes()));
        assert!(!key_of(0, 0, &[], 4, &0x1_0000u32.to_be_bytes()));
        let mut e = 0u32.to_be_bytes().to_vec();
        e.extend(0x1_0000u32.to_be_bytes());
        assert!(!key_of(0, 0, &[], 5, &e));
    }

    #[test]
    fn key_from_sample_flags() {
        assert!(key_of(0x1_0000, 0, &[], 0x400, &0u32.to_be_bytes()));
        assert!(!key_of(0, 0, &[], 0x400, &0x1_0000u32.to_be_bytes()));
        let e = cat(&[&[0; 8], &0x1_0000u32.to_be_bytes()]);
        assert!(!key_of(0, 0, &[], 0x700, &e));
    }

    #[test]
    fn key_from_tfhd_then_trex() {
        assert!(key_of(0x1_0000, 0x20, &0u32.to_be_bytes(), 0, &[]));
        assert!(!key_of(0, 0x20, &0x1_0000u32.to_be_bytes(), 0, &[]));
        assert!(key_of(0, 0, &[], 0, &[]));
        assert!(!key_of(0x1_0000, 0, &[], 0, &[]));
    }

    #[test]
    fn audio_only_is_not_key() {
        let tracks = parse_init(&moov(&TRACKS));
        let m = moof(&[traf(&[tfhd(2, 0, &[]), tfdt0(0), trun(0, 1, &[])])]);
        assert!(!video_key(&m, &tracks));
    }

    #[test]
    fn patches_tfdt_v0_and_v1() {
        let tracks = parse_init(&moov(&TRACKS));
        let mut m = moof(&[
            traf(&[tfhd(1, 0, &[]), tfdt0(270_000), trun(0, 1, &[])]),
            traf(&[tfhd(2, 0, &[]), tfdt1(144_000 + 7_200), trun(0, 1, &[])]),
        ]);
        let base = video_time(&m, &tracks);
        assert_eq!(base, Some((270_000, 90000)));
        patch(&mut m, &tracks, base, 0);
        let t = trafs(&m);
        assert_eq!(tfdt_get(&m, t[0].tfdt.as_ref().unwrap()), 0);
        assert_eq!(tfdt_get(&m, t[1].tfdt.as_ref().unwrap()), 7_200);
        patch(&mut m, &tracks, base, 0);
        let t = trafs(&m);
        assert_eq!(tfdt_get(&m, t[1].tfdt.as_ref().unwrap()), 0);
    }

    #[test]
    fn patches_base_data_offset() {
        let tracks = parse_init(&moov(&TRACKS));
        let mut m = moof(&[traf(&[tfhd(1, 1, &1000u64.to_be_bytes()), trun(0, 1, &[])])]);
        patch(&mut m, &tracks, None, 400);
        let t = trafs(&m);
        assert_eq!(r64(&m, t[0].tfhd.bdo.unwrap()), 600);
    }

    #[test]
    fn evicts_by_time_and_bytes() {
        let t0 = Instant::now();
        let size = vfrag(0, true).len();
        let mut r = Ring::new(2, 1 << 20);
        let mut pos = 0;
        feed(&mut r, &mut pos, &head(), t0);
        for i in 0..5u32 {
            let at = t0 + Duration::from_secs(u64::from(i));
            feed(&mut r, &mut pos, &vfrag(i * 90000, true), at);
        }
        assert_eq!(r.frags.len(), 4);
        assert_eq!(r.evicted, size as u64);
        assert_eq!(r.bytes(), 4 * size);

        let mut r = Ring::new(100, 2 * size);
        let mut pos = 0;
        feed(&mut r, &mut pos, &head(), t0);
        for i in 0..5u32 {
            feed(&mut r, &mut pos, &vfrag(i * 90000, true), t0);
        }
        assert_eq!(r.frags.len(), 2);
        assert_eq!(r.bytes(), 2 * size);
    }

    #[test]
    fn a_reserved_ring_keeps_to_its_memory() {
        let t0 = Instant::now();
        let mut r = Ring::new(100, 1 << 30);
        assert!(r.reserve(100, 3 * PIECE));
        let mut pos = 0;
        feed(&mut r, &mut pos, &head(), t0);
        let left = |r: &Ring| pool(r.home.as_ref().unwrap()).free.len();
        for i in 0..5u32 {
            feed(&mut r, &mut pos, &vfrag(i * 90000, true), t0);
        }
        assert_eq!(r.frags.len(), 3, "one piece each");
        assert_eq!(left(&r), 0);

        // A clip being saved keeps its pieces; the ring goes on with others and returns them.
        let clip = r.snapshot().unwrap();
        feed(&mut r, &mut pos, &vfrag(5 * 90000, true), t0);
        assert_eq!(r.frags.len(), 4);
        let mut out = Vec::new();
        clip.write_to(&mut out).unwrap();
        assert!(out.len() > head().len());
        feed(&mut r, &mut pos, &vfrag(6 * 90000, true), t0);
        assert_eq!(r.frags.len(), 3);
        r.clear();
        assert_eq!(left(&r), 3);
        assert_eq!(pool(r.home.as_ref().unwrap()).extra, 0);
    }

    #[test]
    fn a_lost_fragment_waits_for_a_key_frame() {
        let t0 = Instant::now();
        let mut r = Ring::new(100, 1 << 30);
        let mut pos = 0;
        feed(&mut r, &mut pos, &head(), t0);
        feed(&mut r, &mut pos, &vfrag(0, true), t0);
        r.gap = true;
        feed(&mut r, &mut pos, &vfrag(90000, false), t0);
        assert_eq!(r.frags.len(), 1, "no key frame yet");
        feed(&mut r, &mut pos, &vfrag(180_000, true), t0);
        feed(&mut r, &mut pos, &vfrag(270_000, false), t0);
        assert_eq!(r.frags.len(), 3);
        assert!(!r.gap);
    }

    #[test]
    fn a_replay_shrinks_to_the_memory_left() {
        let rep = ReplayCfg {
            seconds: 300,
            max_mb: 2048,
            ..ReplayCfg::default()
        };
        let rate = 3_000_000;
        let full = replay_fit(rate, &rep, 8 << 30).unwrap();
        assert_eq!((full.seconds, full.short), (300, false));
        assert!(full.bytes > 900_000_000 && full.bytes <= 2048 << 20);
        let less = replay_fit(rate, &rep, 900 << 20).unwrap();
        assert_eq!((less.seconds, less.short), (120, true));
        assert_eq!(replay_fit(rate, &rep, 400 << 20), None);
        assert_eq!(replay_fit(rate, &rep, replay_least(rate) - 1), None);
        assert!(replay_fit(rate, &rep, replay_least(rate)).is_some());
        let tight = ReplayCfg { max_mb: 256, ..rep };
        let cut = replay_fit(rate, &tight, 8 << 30).unwrap();
        assert!(!cut.short && cut.seconds < 90 && cut.bytes <= 256 << 20);
    }

    #[test]
    fn chunked_writes_make_the_same_fragments() {
        let t0 = Instant::now();
        let mut all = head();
        for i in 0..3u32 {
            all.extend(vfrag(i * 90000, true));
        }
        let mut r = Ring::new(60, 1 << 20);
        for (i, c) in all.chunks(13).enumerate() {
            r.write((i * 13) as u64, c, t0);
        }
        assert_eq!(r.frags.len(), 3);
        assert_eq!(r.init, head());
    }

    #[test]
    fn snapshot_starts_at_key_fragment() {
        let t0 = Instant::now();
        let size = vfrag(0, true).len();
        let mut r = Ring::new(60, 1 << 20);
        let mut pos = 0;
        feed(&mut r, &mut pos, &head(), t0);
        for (i, key) in [false, true, false].into_iter().enumerate() {
            feed(&mut r, &mut pos, &vfrag(i as u32 * 90000, key), t0);
        }
        let s = r.snapshot().unwrap();
        assert_eq!(s.frags.len(), 2);
        assert!(s.frags[0].video_key);
        assert_eq!(time_of(&s.frags[0]), 0);
        assert_eq!(time_of(&s.frags[1]), 90000);
        let mut out = Vec::new();
        let n = s.write_to(&mut out).unwrap();
        assert_eq!(n as usize, head().len() + 2 * size);
        assert_eq!(out.len(), n as usize);
        assert_eq!(&out[..head().len()], &head()[..]);

        let mut r = Ring::new(60, 1 << 20);
        let mut pos = 0;
        feed(&mut r, &mut pos, &head(), t0);
        feed(&mut r, &mut pos, &vfrag(0, false), t0);
        assert!(r.snapshot().is_none());
    }

    #[test]
    fn init_patch_by_seek_back() {
        let t0 = Instant::now();
        let mut r = Ring::new(60, 1 << 20);
        let mut pos = 0;
        let mut h = head();
        let at = h.len() - 1;
        h[at] = 9;
        feed(&mut r, &mut pos, &h, t0);
        feed(&mut r, &mut pos, &vfrag(0, true), t0);
        r.write(at as u64, &[5], t0);
        assert_eq!(r.init[at], 5);
        assert_eq!(r.frags.len(), 1);
    }

    fn raw_frag(pos: u64) -> Vec<u8> {
        let build = |off: u32| {
            let e = cat(&[
                &off.to_be_bytes(),
                &0u32.to_be_bytes(),
                &3000u32.to_be_bytes(),
                &5u32.to_be_bytes(),
                &3000u32.to_be_bytes(),
                &5u32.to_be_bytes(),
            ]);
            moof(&[traf(&[tfhd(1, 1, &pos.to_be_bytes()), trun(0x305, 2, &e)])])
        };
        let len = build(0).len() as u32;
        cat(&[&build(len + 8), &bx(b"mdat", &[7; 10])])
    }

    #[test]
    fn inserts_tfdt_and_fixes_offsets() {
        let t0 = Instant::now();
        let h = head();
        let mut r = Ring::new(60, 1 << 20);
        let mut pos = 0;
        feed(&mut r, &mut pos, &h, t0);
        for _ in 0..3 {
            let f = raw_frag(pos);
            feed(&mut r, &mut pos, &f, t0);
        }
        assert_eq!(r.frags.len(), 3);
        for (i, f) in r.frags.iter().enumerate() {
            let t = trafs(&f.moof);
            assert_eq!(t[0].tfhd.flags & 1, 0);
            assert_ne!(t[0].tfhd.flags & 0x20000, 0);
            assert_eq!(
                tfdt_get(&f.moof, t[0].tfdt.as_ref().unwrap()),
                6000 * i as u64
            );
            assert_eq!(
                r32(&f.moof, t[0].trun[0].body + 8) as usize,
                f.moof.len() + 8
            );
            assert_eq!(boxes(&f.moof, 0, f.moof.len()).len(), 1);
            assert!(f.video_key);
        }
        let s = r.snapshot().unwrap();
        assert_eq!(time_of(&s.frags[0]), 0);
        assert_eq!(time_of(&s.frags[2]), 12000);
    }

    #[test]
    fn snapshot_keeps_audio_that_starts_before_the_key_video() {
        let t0 = Instant::now();
        let mut r = Ring::new(60, 1 << 20);
        let mut pos = 0;
        feed(&mut r, &mut pos, &head(), t0);
        feed(&mut r, &mut pos, &vfrag(90000, true), t0);
        let audio = cat(&[
            &moof(&[traf(&[tfhd(2, 0, &[]), tfdt0(40_800), trun(0, 1, &[])])]),
            &bx(b"mdat", &[1; 8]),
        ]);
        feed(&mut r, &mut pos, &audio, t0);
        let s = r.snapshot().unwrap();
        assert_eq!(s.frags.len(), 2);
        assert_eq!(time_of(&s.frags[0]), 13_500);
        assert_eq!(time_of(&s.frags[1]), 0);
    }

    #[test]
    fn scale_sizes() {
        assert_eq!(out_size(2560, 1440, Scale::Source), (2560, 1440));
        assert_eq!(out_size(1440, 2560, Scale::Source), (1440, 2560));
        assert_eq!(out_size(2561, 1441, Scale::Source), (2560, 1440));
        assert_eq!(out_size(2560, 1440, Scale::P1080), (1920, 1080));
        assert_eq!(out_size(1920, 1080, Scale::P1440), (1920, 1080));
        assert_eq!(out_size(3840, 2160, Scale::Half), (1920, 1080));
        assert_eq!(out_size(1366, 768, Scale::P720), (1280, 720));
    }

    #[test]
    fn far_jump_write_refused() {
        let mut r = Ring::new(2, 1 << 20);
        assert!(!r.write(1 << 40, b"abcd", Instant::now()));
        assert!(r.buf.capacity() < 1 << 20);
    }
}

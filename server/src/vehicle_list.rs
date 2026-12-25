//! `vehiclecontent.zmt`, the game's list of its vehicles, from several resources.
//!
//! A vehicle with a model of its own is known to the game through this one file: it names the metadata file that
//! holds the vehicle's definitions, and the vehicle itself. Every resource that adds a vehicle therefore carries a
//! copy of the game's list with its own lines added, and the game takes only one file of that name. [`merge`] makes
//! that one: the first resource's list, with the lines the others have and it does not.
//!
//! The file is a RAGE metadata file in its big-endian container (`PSIN`): sections of a tag, a length and a body.
//! `PSIN` holds a table of typed blocks and then the blocks; a reference is `block | offset << 20`, blocks from 1.
//! The last section, `CHKS`, holds the file's length and a checksum. Only lines at the end of two arrays are added:
//! everything the first list holds stays where it is.

/// The file's name as the game knows it.
pub const NAME: &str = "vehiclecontent.zmt";

/// The list's own record, one of its packs (a name and the vehicles in it), and two plain element types.
const ROOT: u32 = 0x3021_e8c0;
const PACK: u32 = 0xbd74_776b;
const STRINGS: u32 = 0x44;
const HASHES: u32 = 0x4a;
/// In the root: the packs, and the names of the metadata files that hold vehicle definitions.
const PACKS_AT: usize = 0x60;
const FILES_AT: usize = 0x80;
/// In a pack: its name, and its vehicles (the 32-bit hash of each name).
const PACK_LEN: usize = 0x18;
const PACK_VEHICLES_AT: usize = 8;
const STRING_LEN: usize = 0x10;
/// The most vehicles or files one list may name: a real one has some 330.
const MAX_LINES: usize = 1 << 16;
const NO_POINTER: u64 = 0xaaaa_aaaa_aaaa_aaaa;

type Read<T> = Result<T, &'static str>;

fn be32(b: &[u8], at: usize) -> Read<u32> {
    b.get(at..at + 4).map(|v| u32::from_be_bytes([v[0], v[1], v[2], v[3]])).ok_or("it is cut short")
}

fn le32(b: &[u8], at: usize) -> Read<u32> {
    b.get(at..at + 4).map(|v| u32::from_le_bytes([v[0], v[1], v[2], v[3]])).ok_or("it is cut short")
}

fn le64(b: &[u8], at: usize) -> Read<u64> {
    Ok(u64::from(le32(b, at)?) | u64::from(le32(b, at + 4)?) << 32)
}

/// The checksum of the whole file, with the two numbers of its `CHKS` section as zero.
fn checksum(file: &[u8]) -> u32 {
    let mut h = 0x3fac_7125u32;
    for &b in file {
        // The game adds each byte as a signed one.
        h = h.wrapping_add(b as i8 as u32).wrapping_mul(0x401);
        h ^= h >> 6;
    }
    h = h.wrapping_mul(9);
    (h ^ h >> 11).wrapping_mul(0x8001)
}

struct List {
    /// Each block's type and bytes, in order.
    blocks: Vec<(u32, Vec<u8>)>,
    /// The sections after `PSIN` and before `CHKS`, as they are.
    rest: Vec<u8>,
    /// The bytes of `CHKS` after its two numbers.
    tail: [u8; 4],
}

/// An array's place: its block (from 0), its first byte there and its length in elements.
#[derive(Clone, Copy)]
struct Span {
    block: usize,
    at: usize,
    len: usize,
}

impl List {
    fn read(file: &[u8]) -> Read<List> {
        if file.get(..4) != Some(b"PSIN") {
            return Err("it is not a RAGE metadata file (PSIN)");
        }
        let end = be32(file, 4)? as usize;
        let sum_at = file.len().checked_sub(20).filter(|&at| at >= end).ok_or("it is cut short")?;
        if file.get(sum_at..sum_at + 8) != Some(b"CHKS\0\0\0\x14") {
            return Err("it has no checksum at its end");
        }
        let mut zeroed = file.to_vec();
        zeroed[sum_at + 8..sum_at + 16].fill(0);
        if be32(file, sum_at + 8)? as usize != file.len() || be32(file, sum_at + 12)? != checksum(&zeroed) {
            return Err("its checksum is wrong");
        }
        let (mut table, mut at) = (Vec::new(), 8);
        while at + 16 <= end && le64(file, at + 8)? == NO_POINTER {
            table.push((le32(file, at)?, le32(file, at + 4)? as usize));
            at += 16;
        }
        let mut blocks = Vec::with_capacity(table.len());
        at = at.next_multiple_of(16);
        for (kind, len) in table {
            let bytes = at.checked_add(len).filter(|&e| e <= end).and_then(|e| file.get(at..e)).ok_or("a block runs past its end")?;
            blocks.push((kind, bytes.to_vec()));
            at = (at + len).next_multiple_of(16);
        }
        if at != end {
            return Err("its blocks do not fill it");
        }
        let tail = [file[sum_at + 16], file[sum_at + 17], file[sum_at + 18], file[sum_at + 19]];
        Ok(List { blocks, rest: file[end..sum_at].to_vec(), tail })
    }

    fn write(&self) -> Vec<u8> {
        let mut out = b"PSIN\0\0\0\0".to_vec();
        for (kind, bytes) in &self.blocks {
            out.extend_from_slice(&kind.to_le_bytes());
            out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            out.extend_from_slice(&NO_POINTER.to_le_bytes());
        }
        out.resize(out.len().next_multiple_of(16), b'p');
        for (_, bytes) in &self.blocks {
            out.extend_from_slice(bytes);
            out.resize(out.len().next_multiple_of(16), 0);
        }
        let end = out.len() as u32;
        out[4..8].copy_from_slice(&end.to_be_bytes());
        out.extend_from_slice(&self.rest);
        let sum_at = out.len();
        out.extend_from_slice(b"CHKS\0\0\0\x14\0\0\0\0\0\0\0\0");
        out.extend_from_slice(&self.tail);
        let (len, sum) = (out.len() as u32, checksum(&out));
        out[sum_at + 8..sum_at + 12].copy_from_slice(&len.to_be_bytes());
        out[sum_at + 12..sum_at + 16].copy_from_slice(&sum.to_be_bytes());
        out
    }

    fn root(&self) -> Read<usize> {
        let mut roots = self.blocks.iter().enumerate().filter(|(_, b)| b.0 == ROOT);
        match (roots.next(), roots.next()) {
            (Some((i, b)), None) if b.1.len() == 0x90 => Ok(i),
            _ => Err("it is not the game's list of vehicles"),
        }
    }

    /// The array whose field is at `at` of block `holder`, of elements of `kind`, `size` bytes each.
    fn span(&self, holder: usize, at: usize, kind: u32, size: usize) -> Read<Span> {
        let b = &self.blocks[holder].1;
        let (cap, len, to) = (le32(b, at)?, le32(b, at + 4)? as usize, le64(b, at + 8)?);
        if len == 0 || len > cap as usize || len > MAX_LINES {
            return Err("one of its arrays is empty or too long");
        }
        let block = ((to & 0xf_ffff) as usize).wrapping_sub(1);
        let from = (to >> 20) as usize;
        match self.blocks.get(block) {
            Some((k, bytes)) if *k == kind && from.checked_add(len * size).is_some_and(|e| e <= bytes.len()) => Ok(Span { block, at: from, len }),
            _ => Err("one of its arrays points outside it"),
        }
    }

    /// A string element: up to 15 bytes in place, its length in the last byte with the top bit set; or a reference
    /// and a 16-bit length.
    fn string(&self, b: &[u8]) -> Read<Vec<u8>> {
        if b[15] & 0x80 != 0 {
            return b.get(..(b[15] & 0x7f) as usize).filter(|s| s.len() < 16).map(<[u8]>::to_vec).ok_or("a name in it is too long");
        }
        let (to, len) = (le64(b, 0)?, usize::from(b[8]) | usize::from(b[9]) << 8);
        let from = (to >> 20) as usize;
        let block = self.blocks.get(((to & 0xf_ffff) as usize).wrapping_sub(1));
        block.and_then(|(_, bytes)| bytes.get(from..from.checked_add(len)?)).map(<[u8]>::to_vec).ok_or("a name in it points outside it")
    }

    fn files(&self) -> Read<Vec<Vec<u8>>> {
        let s = self.span(self.root()?, FILES_AT, STRINGS, STRING_LEN)?;
        let bytes = &self.blocks[s.block].1[s.at..s.at + s.len * STRING_LEN];
        bytes.chunks_exact(STRING_LEN).map(|e| self.string(e)).collect()
    }

    /// Each pack: its name, where it is (block and byte), and its vehicles.
    fn packs(&self) -> Read<Vec<(u32, usize, usize, Vec<u32>)>> {
        let s = self.span(self.root()?, PACKS_AT, PACK, PACK_LEN)?;
        (0..s.len)
            .map(|i| {
                let at = s.at + i * PACK_LEN;
                let v = self.span(s.block, at + PACK_VEHICLES_AT, HASHES, 4)?;
                let hashes = (0..v.len).map(|k| le32(&self.blocks[v.block].1, v.at + 4 * k)).collect::<Read<_>>()?;
                Ok((le32(&self.blocks[s.block].1, at)?, s.block, at, hashes))
            })
            .collect()
    }

    /// Adds `more` (whole elements) to the end of the array whose field is at `at` of block `holder`. The array
    /// moves to the end of its block when others follow it; its old bytes stay, unused.
    fn extend(&mut self, holder: usize, at: usize, kind: u32, size: usize, more: &[u8]) -> Read<()> {
        if more.is_empty() {
            return Ok(());
        }
        let s = self.span(holder, at, kind, size)?;
        let bytes = &mut self.blocks[s.block].1;
        let (old, mut from) = (s.at..s.at + s.len * size, s.at);
        if old.end != bytes.len() {
            bytes.resize(bytes.len().next_multiple_of(16), 0);
            from = bytes.len();
            bytes.extend_from_within(old);
        }
        bytes.extend_from_slice(more);
        let len = (s.len + more.len() / size) as u32;
        let field = &mut self.blocks[holder].1[at..at + 16];
        field[..4].copy_from_slice(&len.to_le_bytes());
        field[4..8].copy_from_slice(&len.to_le_bytes());
        field[8..].copy_from_slice(&((from as u64) << 20 | (s.block as u64 + 1)).to_le_bytes());
        Ok(())
    }

    /// `name` as a string element, its bytes kept in the block the list's other long names are in.
    fn new_string(&mut self, name: &[u8]) -> Read<[u8; STRING_LEN]> {
        let mut e = [0u8; STRING_LEN];
        if name.len() < 16 {
            e[..name.len()].copy_from_slice(name);
            e[15] = 0x80 | name.len() as u8;
            return Ok(e);
        }
        let len = u16::try_from(name.len()).map_err(|_| "a name in it is too long")?;
        let block = self.blocks.iter().position(|b| b.0 == 0x10).ok_or("it has no place for long names")?;
        let bytes = &mut self.blocks[block].1;
        let to = (bytes.len() as u64) << 20 | (block as u64 + 1);
        bytes.extend_from_slice(name);
        bytes.push(0);
        e[..8].copy_from_slice(&to.to_le_bytes());
        e[8..10].copy_from_slice(&len.to_le_bytes());
        e[10..12].copy_from_slice(&len.saturating_add(1).to_le_bytes());
        e[12] = 1;
        Ok(e)
    }
}

/// The first of `lists` with the lines the others have and it does not: metadata files, and vehicles of the packs
/// it has. Also how many vehicles were added. An error says which list (from 0) cannot be read, and why.
pub fn merge(lists: &[Vec<u8>]) -> Result<(Vec<u8>, usize), (usize, &'static str)> {
    let mut out = List::read(lists.first().ok_or((0, "there is none"))?).map_err(|e| (0, e))?;
    let mut added = 0;
    for (i, file) in lists.iter().enumerate().skip(1) {
        added += List::read(file).and_then(|l| add(&mut out, &l)).map_err(|e| (i, e))?;
    }
    let bytes = out.write();
    // What goes to every player is read again first.
    List::read(&bytes).and_then(|l| Ok((l.files()?, l.packs()?))).map_err(|e| (0, e))?;
    Ok((bytes, added))
}

fn add(out: &mut List, other: &List) -> Read<usize> {
    let root = out.root()?;
    let have = out.files()?;
    let same = |a: &[u8], b: &[u8]| a.eq_ignore_ascii_case(b);
    let mut more = Vec::new();
    for name in other.files()?.iter().filter(|n| !have.iter().any(|h| same(h, n))) {
        more.extend_from_slice(&out.new_string(name)?);
    }
    out.extend(root, FILES_AT, STRINGS, STRING_LEN, &more)?;
    let mut added = 0;
    for (name, _, _, vehicles) in other.packs()? {
        let (_, block, at, have) = out.packs()?.into_iter().find(|p| p.0 == name).ok_or("it has a pack the first list does not")?;
        let new: Vec<u8> = vehicles.iter().filter(|v| !have.contains(v)).flat_map(|v| v.to_le_bytes()).collect();
        added += new.len() / 4;
        out.extend(block, at + PACK_VEHICLES_AT, HASHES, 4, &new)?;
    }
    Ok(added)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A list in the game's own shape (made here, no game data): `files`, and one pack `Priority_1` of `vehicles`. A
    /// second array of strings follows the files, as in the real one, where the files are not at their block's end.
    pub(crate) fn list(files: &[&str], vehicles: &[u32]) -> Vec<u8> {
        let mut l = List {
            blocks: vec![(PACK, vec![0; PACK_LEN]), (STRINGS, Vec::new()), (0x10, Vec::new()), (ROOT, vec![0; 0x90]), (HASHES, Vec::new())],
            rest: b"LSCH\0\0\0\x0cabcd".to_vec(),
            tail: *b"zppp",
        };
        let mut strings = Vec::new();
        for f in files {
            strings.extend_from_slice(&l.new_string(f.as_bytes()).unwrap());
        }
        strings.extend_from_slice(&l.new_string(b"after").unwrap());
        l.blocks[1].1 = strings;
        l.blocks[4].1 = vehicles.iter().flat_map(|v| v.to_le_bytes()).collect();
        let field = |n: usize, block: u64| [(n as u32).to_le_bytes().as_slice(), &(n as u32).to_le_bytes(), &block.to_le_bytes()].concat();
        l.blocks[0].1[..4].copy_from_slice(&0x31ef_8f32u32.to_le_bytes());
        l.blocks[0].1[PACK_VEHICLES_AT..].copy_from_slice(&field(vehicles.len(), 5));
        l.blocks[3].1[PACKS_AT..PACKS_AT + 16].copy_from_slice(&field(1, 1));
        l.blocks[3].1[FILES_AT..].copy_from_slice(&field(files.len(), 2));
        l.write()
    }

    pub(crate) fn lines(file: &[u8]) -> (Vec<String>, Vec<u32>) {
        let l = List::read(file).unwrap();
        let files = l.files().unwrap().into_iter().map(|f| String::from_utf8(f).unwrap()).collect();
        (files, l.packs().unwrap().remove(0).3)
    }

    const GAME: [&str; 2] = ["common_vehicle", "lights_and_vehicleinfo"];

    #[test]
    fn a_list_is_written_as_it_was_read() {
        let a = list(&GAME, &[1, 2, 3]);
        assert_eq!(List::read(&a).unwrap().write(), a);
        assert_eq!(lines(&a), (GAME.map(String::from).to_vec(), vec![1, 2, 3]));
    }

    #[test]
    fn each_resource_keeps_its_vehicle() {
        let a = list(&[GAME[0], GAME[1], "tenfgt3_vehicleinfo"], &[1, 2, 3, 10]);
        let b = list(&[GAME[0], GAME[1], "a_much_longer_name_vehicleinfo"], &[1, 2, 3, 20]);
        let c = list(&[GAME[0], GAME[1], "short"], &[1, 2, 3, 30, 31]);
        let (m, added) = merge(&[a.clone(), b, c]).unwrap();
        assert_eq!(added, 3);
        let (files, vehicles) = lines(&m);
        assert_eq!(files, ["common_vehicle", "lights_and_vehicleinfo", "tenfgt3_vehicleinfo", "a_much_longer_name_vehicleinfo", "short"]);
        assert_eq!(vehicles, [1, 2, 3, 10, 20, 30, 31]);
        // The array after the files is where it was, with what it held.
        let l = List::read(&m).unwrap();
        assert_eq!(l.string(&l.blocks[1].1[48..64]).unwrap(), b"after");
        // The same lines again add nothing.
        assert_eq!(merge(&[m.clone(), a]).unwrap(), (m, 0));
    }

    #[test]
    fn a_broken_list_says_which_one() {
        let a = list(&GAME, &[1]);
        assert_eq!(merge(&[]).unwrap_err().0, 0);
        assert_eq!(merge(&[b"RSC8".to_vec(), a.clone()]).unwrap_err().0, 0);
        let mut changed = a.clone();
        changed[120] ^= 1;
        assert_eq!(merge(&[a.clone(), changed]).unwrap_err(), (1, "its checksum is wrong"));
        // Cut anywhere: refused, never a panic.
        for n in 0..a.len() {
            assert_eq!(merge(&[a.clone(), a[..n].to_vec()]).unwrap_err().0, 1);
        }
        // Any byte changed under a right checksum: read or refused, never a panic.
        for at in 0..a.len() - 20 {
            for v in [0u8, 0x7f, 0xff] {
                let mut b = a.clone();
                b[at] = v;
                let sum_at = b.len() - 20;
                b[sum_at + 8..sum_at + 16].fill(0);
                let (len, sum) = (b.len() as u32, checksum(&b));
                b[sum_at + 8..sum_at + 12].copy_from_slice(&len.to_be_bytes());
                b[sum_at + 12..sum_at + 16].copy_from_slice(&sum.to_be_bytes());
                let _ = merge(&[a.clone(), b.clone()]);
                let _ = merge(&[b, a.clone()]);
            }
        }
    }

    /// The game's own list with a vehicle added, when a file is given: `VIMP_VEHICLE_LIST=<file> cargo test`.
    #[test]
    fn a_real_list() {
        let Some(path) = std::env::var_os("VIMP_VEHICLE_LIST") else { return };
        let real = std::fs::read(path).unwrap();
        let l = List::read(&real).unwrap();
        assert_eq!(l.write(), real, "written as it was read");
        let (files, vehicles) = (l.files().unwrap(), l.packs().unwrap()[0].3.clone());
        let mut other = List::read(&real).unwrap();
        let name = other.new_string(b"another_vehicle_info").unwrap();
        let root = other.root().unwrap();
        other.extend(root, FILES_AT, STRINGS, STRING_LEN, &name).unwrap();
        let (_, block, at, _) = other.packs().unwrap().remove(0);
        other.extend(block, at + PACK_VEHICLES_AT, HASHES, 4, &0x1234_5678u32.to_le_bytes()).unwrap();
        let (m, added) = merge(&[real, other.write()]).unwrap();
        let m = List::read(&m).unwrap();
        assert_eq!(added, 1);
        assert_eq!(m.files().unwrap(), [files, vec![b"another_vehicle_info".to_vec()]].concat());
        assert_eq!(m.packs().unwrap()[0].3, [vehicles, vec![0x1234_5678]].concat());
    }
}

use crate::encoding::read::{Error, Read};
use std::convert::TryFrom;
use crate::encoding::write::Write;
use std::convert::TryInto;

pub trait VarInt: Sized + Copy {
    fn write<W: Write>(&self, w: &mut W);
    fn read<R: Read>(r: &mut R) -> Result<Self, Error>;
}

impl VarInt for usize {
    #[inline]
    fn write<W: Write>(&self, w: &mut W) {
        write_var_u64(*self as u64, w)
    }

    #[inline]
    fn read<R: Read>(r: &mut R) -> Result<Self, Error> {
        usize::try_from(read_var_u64(r)?).map_err(|_| Error::InvalidVarInt)
    }
}

impl VarInt for u128 {
    fn write<W: Write>(&self, w: &mut W) {
        let mut value = *self;
        while value >= 0b10000000 {
            let b = ((value & 0b01111111) as u8) | 0b10000000;
            w.write_u8(b);
            value = value >> 7;
        }

        w.write_u8((value & 0b01111111) as u8)
    }

    #[inline]
    fn read<R: Read>(r: &mut R) -> Result<Self, Error> {
        let mut num = 0u128;
        let mut shift: u32 = 0;
        loop {
            let b = r.read_u8()?;
            let payload = (b & 0b0111_1111) as u128;
            if shift >= 128 || (shift == 126 && payload > 3) {
                return Err(Error::InvalidVarInt);
            }
            num |= payload << shift;
            if b < 0b1000_0000 {
                return Ok(num);
            }
            shift += 7;
        }
    }
}

impl VarInt for u64 {
    #[inline]
    fn write<W: Write>(&self, w: &mut W) {
        write_var_u64(*self, w)
    }

    #[inline]
    fn read<R: Read>(r: &mut R) -> Result<Self, Error> {
        read_var_u64(r)
    }
}

impl VarInt for u32 {
    #[inline]
    fn write<W: Write>(&self, w: &mut W) {
        write_var_u32(*self, w)
    }

    #[inline]
    fn read<R: Read>(r: &mut R) -> Result<Self, Error> {
        read_var_u32(r)
    }
}

impl VarInt for u16 {
    #[inline]
    fn write<W: Write>(&self, w: &mut W) {
        write_var_u32(*self as u32, w)
    }

    fn read<R: Read>(r: &mut R) -> Result<Self, Error> {
        let value = read_var_u32(r)?;
        if let Ok(value) = value.try_into() {
            Ok(value)
        } else {
            Err(Error::InvalidVarInt)
        }
    }
}

impl VarInt for u8 {
    #[inline]
    fn write<W: Write>(&self, w: &mut W) {
        write_var_u32(*self as u32, w)
    }

    fn read<R: Read>(r: &mut R) -> Result<Self, Error> {
        let value = read_var_u32(r)?;
        if let Ok(value) = value.try_into() {
            Ok(value)
        } else {
            Err(Error::InvalidVarInt)
        }
    }
}

impl VarInt for isize {
    #[inline]
    fn write<W: Write>(&self, w: &mut W) {
        write_var_i64(*self as i64, w)
    }

    fn read<R: Read>(r: &mut R) -> Result<Self, Error> {
        let value = read_var_i64(r)?;
        if let Ok(value) = value.try_into() {
            Ok(value)
        } else {
            Err(Error::InvalidVarInt)
        }
    }
}

impl VarInt for i64 {
    #[inline]
    fn write<W: Write>(&self, w: &mut W) {
        write_var_i64(*self, w)
    }

    #[inline]
    fn read<R: Read>(r: &mut R) -> Result<Self, Error> {
        read_var_i64(r)
    }
}

impl VarInt for i32 {
    #[inline]
    fn write<W: Write>(&self, w: &mut W) {
        write_var_i64(*self as i64, w)
    }

    fn read<R: Read>(r: &mut R) -> Result<Self, Error> {
        let value = read_var_i64(r)?;
        if let Ok(value) = value.try_into() {
            Ok(value)
        } else {
            Err(Error::InvalidVarInt)
        }
    }
}

impl VarInt for i16 {
    #[inline]
    fn write<W: Write>(&self, w: &mut W) {
        write_var_i64(*self as i64, w)
    }

    fn read<R: Read>(r: &mut R) -> Result<Self, Error> {
        let value = read_var_i64(r)?;
        if let Ok(value) = value.try_into() {
            Ok(value)
        } else {
            Err(Error::InvalidVarInt)
        }
    }
}

impl VarInt for i8 {
    #[inline]
    fn write<W: Write>(&self, w: &mut W) {
        write_var_i64(*self as i64, w)
    }

    fn read<R: Read>(r: &mut R) -> Result<Self, Error> {
        let value = read_var_i64(r)?;
        if let Ok(value) = value.try_into() {
            Ok(value)
        } else {
            Err(Error::InvalidVarInt)
        }
    }
}

fn write_var_u32<W: Write>(mut value: u32, w: &mut W) {
    while value >= 0b10000000 {
        let b = ((value & 0b01111111) as u8) | 0b10000000;
        w.write_u8(b);
        value = value >> 7;
    }

    w.write_u8((value & 0b01111111) as u8)
}

fn write_var_u64<W: Write>(mut value: u64, w: &mut W) {
    while value >= 0b10000000 {
        let b = ((value & 0b01111111) as u8) | 0b10000000;
        w.write_u8(b);
        value = value >> 7;
    }

    w.write_u8((value & 0b01111111) as u8)
}

fn write_var_i64_parts<W: Write>(mut mag: u64, is_negative: bool, w: &mut W) {
    w.write_u8(
        // whether to continue reading
        (if mag > 0b0011_1111 { 0b1000_0000 } else { 0 })
            // whether number is negative
            | (if is_negative { 0b0100_0000 } else { 0 })
            // number
            | (0b0011_1111 & mag) as u8,
    );
    mag >>= 6;
    while mag > 0 {
        w.write_u8(
            (if mag > 0b0111_1111 { 0b1000_0000 } else { 0 }) | (0b0111_1111 & mag) as u8,
        );
        mag >>= 7;
    }
}

fn write_var_i64<W: Write>(value: i64, w: &mut W) {
    let is_negative = value < 0;
    write_var_i64_parts(value.unsigned_abs(), is_negative, w);
}

fn read_var_u64<R: Read>(r: &mut R) -> Result<u64, Error> {
    let mut num: u64 = 0;
    let mut shift: u32 = 0;
    loop {
        let b = r.read_u8()?;
        let payload = (b & 0b0111_1111) as u64;
        if shift >= 64 || (shift == 63 && payload > 1) {
            return Err(Error::InvalidVarInt);
        }
        num |= payload << shift;
        if b < 0b1000_0000 {
            return Ok(num);
        }
        shift += 7;
    }
}

fn read_var_u32<R: Read>(r: &mut R) -> Result<u32, Error> {
    // Allow up to valid 64-bit unsigned varints (truncating to low 32 bits) for Yjs
    // compatibility while still rejecting overlong/overflowing (>64-bit) encodings.
    Ok(read_var_u64(r)? as u32)
}

fn read_var_i64_raw<R: Read>(reader: &mut R) -> Result<(i64, bool), Error> {
    let b0 = reader.read_u8()?;
    let mut mag: u64 = (b0 & 0b0011_1111) as u64;
    let is_negative = (b0 & 0b0100_0000) != 0;
    let mut shift: u32 = 6;
    if (b0 & 0b1000_0000) != 0 {
        loop {
            let b = reader.read_u8()?;
            let payload = (b & 0b0111_1111) as u64;
            if shift >= 64 || (shift == 62 && payload > 3) {
                return Err(Error::InvalidVarInt);
            }
            mag |= payload << shift;
            if b < 0b1000_0000 {
                break;
            }
            shift += 7;
        }
    }
    let value = if is_negative {
        if mag == (i64::MAX as u64) + 1 {
            i64::MIN
        } else if mag <= i64::MAX as u64 {
            -(mag as i64)
        } else {
            return Err(Error::InvalidVarInt);
        }
    } else if mag <= i64::MAX as u64 {
        mag as i64
    } else {
        return Err(Error::InvalidVarInt);
    };
    Ok((value, is_negative))
}

fn read_var_i64<R: Read>(reader: &mut R) -> Result<i64, Error> {
    read_var_i64_raw(reader).map(|(value, _)| value)
}

pub trait SignedVarInt: Sized + Copy {
    fn write_signed<W: Write>(value: &Signed<Self>, w: &mut W);
    fn read_signed<R: Read>(r: &mut R) -> Result<Signed<Self>, Error>;
}

/// Struct which recognizes signed integer values. This special case has been build for Yjs encoding
/// compatibility, which recognizes differences between `0` and `-0`, which is used in some
/// cases (eg. `UIntOptRleDecoder`).
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Signed<T: Sized + Copy> {
    value: T,
    is_negative: bool,
}

impl<T: Sized + Copy> Signed<T> {
    pub fn new(value: T, is_negative: bool) -> Self {
        Signed { value, is_negative }
    }

    /// Returns true is stored number is a positive value.
    pub fn is_positive(&self) -> bool {
        !self.is_negative
    }

    /// Returns true is stored number is a negative value (including `-0` as a special case).
    pub fn is_negative(&self) -> bool {
        self.is_negative
    }

    /// Returns a stored value.
    pub fn value(&self) -> T {
        self.value
    }

    /// Maps contents of a [Signed] value container to a new data type, retaining the sign
    /// information.
    pub fn map<F, U>(&self, f: F) -> Signed<U>
    where
        F: FnOnce(T) -> U,
        U: Sized + Copy,
    {
        let mapped = f(self.value);
        Signed::new(mapped, self.is_negative)
    }
}

impl SignedVarInt for i64 {
    fn write_signed<W: Write>(s: &Signed<Self>, w: &mut W) {
        write_var_i64_parts(s.value.unsigned_abs(), s.is_negative, w);
    }

    fn read_signed<R: Read>(reader: &mut R) -> Result<Signed<Self>, Error> {
        let (value, is_negative) = read_var_i64_raw(reader)?;
        Ok(Signed::new(value, is_negative))
    }
}

impl SignedVarInt for isize {
    fn write_signed<W: Write>(value: &Signed<Self>, w: &mut W) {
        let value = value.map(|v| v as i64);
        i64::write_signed(&value, w)
    }

    fn read_signed<R: Read>(r: &mut R) -> Result<Signed<Self>, Error> {
        let result = i64::read_signed(r)?;
        match result.value.try_into() {
            Ok(i) => Ok(Signed::new(i, result.is_negative)),
            Err(_) => Err(Error::InvalidVarInt),
        }
    }
}

impl SignedVarInt for i32 {
    fn write_signed<W: Write>(value: &Signed<Self>, w: &mut W) {
        let value = value.map(|v| v as i64);
        i64::write_signed(&value, w)
    }

    fn read_signed<R: Read>(r: &mut R) -> Result<Signed<Self>, Error> {
        let result = i64::read_signed(r)?;
        match result.value.try_into() {
            Ok(i) => Ok(Signed::new(i, result.is_negative)),
            Err(_) => Err(Error::InvalidVarInt),
        }
    }
}

impl SignedVarInt for i16 {
    fn write_signed<W: Write>(value: &Signed<Self>, w: &mut W) {
        let value = value.map(|v| v as i64);
        i64::write_signed(&value, w)
    }

    fn read_signed<R: Read>(r: &mut R) -> Result<Signed<Self>, Error> {
        let result = i64::read_signed(r)?;
        match result.value.try_into() {
            Ok(i) => Ok(Signed::new(i, result.is_negative)),
            Err(_) => Err(Error::InvalidVarInt),
        }
    }
}

impl SignedVarInt for i8 {
    fn write_signed<W: Write>(value: &Signed<Self>, w: &mut W) {
        let value = value.map(|v| v as i64);
        i64::write_signed(&value, w)
    }

    fn read_signed<R: Read>(r: &mut R) -> Result<Signed<Self>, Error> {
        let result = i64::read_signed(r)?;
        match result.value.try_into() {
            Ok(i) => Ok(Signed::new(i, result.is_negative)),
            Err(_) => Err(Error::InvalidVarInt),
        }
    }
}

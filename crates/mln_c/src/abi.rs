//! The versioning rules of the headers' structs: a leading `size` that says
//! how much of the struct the caller knows, `fields` bits that say which
//! option members are set, and enum values from a closed range.

use core::ops::RangeInclusive;
use core::time::Duration;

use crate::error::Error;
use crate::generated::types::mln_unit_bezier;

/// A header struct that starts with a `uint32_t size`.
///
/// # Safety
///
/// The type is a `#[repr(C)]` struct whose first field is `size: u32`, and
/// every bit pattern of zeros is a valid value of it, as for the headers'
/// structs of integers, pointers and nullable function pointers.
pub(crate) unsafe trait Versioned: Copy {
    /// The C type's name, for diagnostics.
    const NAME: &'static str;
    /// The smallest `size` that a caller may declare: the struct's size when
    /// the headers first published it.
    const FIRST_SIZE: usize = size_of::<Self>();
}

/// The `size` that `pointer`'s struct declares, checked against
/// [`Versioned::FIRST_SIZE`].
///
/// # Safety
///
/// `pointer` is non-null, aligned, and its first four bytes are initialized.
unsafe fn declared_size<T: Versioned>(pointer: *const T) -> Result<usize, Error> {
    // SAFETY: the caller's contract; `size` is the first field.
    let size = unsafe { pointer.cast::<u32>().read() } as usize;
    if size < T::FIRST_SIZE {
        return Err(Error::invalid_argument(format!("{}.size is too small", T::NAME)));
    }
    Ok(size)
}

/// Checks a caller's output struct: non-null, of a size that covers its
/// first version.
///
/// # Safety
///
/// `pointer` is null, or points to a struct whose `size` is initialized.
pub(crate) unsafe fn check_out_size<T: Versioned>(pointer: *const T) -> Result<(), Error> {
    if pointer.is_null() {
        return Err(Error::invalid_argument(format!("{} must not be null", T::NAME)));
    }
    // SAFETY: non-null, and the caller's contract.
    unsafe { declared_size(pointer) }.map(drop)
}

/// Copies a caller's struct into an uninitialized buffer: the members its
/// `size` covers, with every later byte zero, as a caller compiled against
/// older headers expects. Callers read only the fields their masks or tags
/// mark as initialized, through raw pointers.
///
/// # Safety
///
/// `pointer` is null, or points to a readable struct of the `size` it
/// declares, with `size` initialized.
pub(crate) unsafe fn read_sized_uninit<T: Versioned>(pointer: *const T) -> Result<core::mem::MaybeUninit<T>, Error> {
    if pointer.is_null() {
        return Err(Error::invalid_argument(format!("{} must not be null", T::NAME)));
    }
    // SAFETY: non-null, and the caller's contract.
    let size = unsafe { declared_size(pointer) }?;
    let mut value = core::mem::MaybeUninit::<T>::zeroed();
    // SAFETY: `min(size, size_of::<T>())` bytes are readable from the caller's
    // struct and writable in `value`, and the two don't overlap.
    unsafe {
        core::ptr::copy_nonoverlapping(
            pointer.cast::<core::mem::MaybeUninit<u8>>(),
            value.as_mut_ptr().cast::<core::mem::MaybeUninit<u8>>(),
            size.min(size_of::<T>()),
        );
    }
    Ok(value)
}

/// Copies a caller's struct: the members its `size` covers, with every later
/// member zero, as a caller compiled against older headers expects.
///
/// # Safety
///
/// `pointer` is null, or points to a readable struct of the `size` it
/// declares.
pub(crate) unsafe fn read_sized<T: Versioned>(pointer: *const T) -> Result<T, Error> {
    // SAFETY: the caller's contract; `T` is initialized across `size` bytes
    // and zero is a valid `T` for the remaining bytes.
    unsafe { read_sized_uninit(pointer).map(|value| value.assume_init()) }
}

/// Writes `value` to a caller's struct, as much of it as the caller's `size`
/// declares, which stays as the caller set it.
///
/// # Safety
///
/// `pointer` is null, or points to a writable struct of the `size` it
/// declares, with `size` initialized.
pub(crate) unsafe fn write_sized<T: Versioned>(pointer: *mut T, value: &T) -> Result<(), Error> {
    if pointer.is_null() {
        return Err(Error::invalid_argument(format!("{} must not be null", T::NAME)));
    }
    // SAFETY: non-null, and the caller's contract.
    let size = unsafe { declared_size(pointer) }?;
    let length = size.min(size_of::<T>());
    let skip = size_of::<u32>();
    // SAFETY: the bytes after `size` up to `length` are writable in the
    // caller's struct and readable in `value`, and the two don't overlap.
    unsafe {
        core::ptr::copy_nonoverlapping(
            std::ptr::from_ref::<T>(value).cast::<u8>().add(skip),
            pointer.cast::<u8>().add(skip),
            length - skip,
        );
    }
    Ok(())
}

/// The `fields` bits of an option struct, which say which of its members are
/// set.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Fields(u32);

impl Fields {
    /// Checks that `bits` sets only bits of `known`.
    pub(crate) fn new(bits: u32, known: u32, name: &str) -> Result<Self, Error> {
        if bits & !known != 0 {
            return Err(Error::invalid_argument(format!("{name} has unknown bits {:#x}", bits & !known)));
        }
        Ok(Self(bits))
    }

    /// Whether `bit` is set.
    pub(crate) fn has(self, bit: u32) -> bool {
        self.0 & bit != 0
    }

    /// `value` when `bit` is set.
    pub(crate) fn get<T>(self, bit: u32, value: T) -> Option<T> {
        self.has(bit).then_some(value)
    }

    /// Reads `*ptr` only when `bit` is set, leaving unmasked members unread.
    ///
    /// # Safety
    ///
    /// When `bit` is set, `ptr` is valid for reads and points to an
    /// initialized `T`.
    pub(crate) unsafe fn read<T>(self, bit: u32, ptr: *const T) -> Option<T> {
        // SAFETY: the caller's contract when `bit` is set.
        self.has(bit).then(|| unsafe { ptr.read() })
    }
}

/// Checks that an enum value is one that the headers define.
pub(crate) fn enum_value(value: u32, valid: RangeInclusive<u32>, name: &str) -> Result<u32, Error> {
    if valid.contains(&value) {
        Ok(value)
    } else {
        Err(Error::invalid_argument(format!("{name} {value} is out of range")))
    }
}

/// Converts `milliseconds` to a [`Duration`] of whole nanoseconds: finite, not
/// negative, and below `u64::MAX` nanoseconds (which the nearest `f64` rounds
/// up past).
pub(crate) fn duration_ms(milliseconds: f64, name: &str) -> Result<Duration, Error> {
    let nanos = milliseconds * 1e6;
    if milliseconds.is_finite() && milliseconds >= 0.0 && nanos < u64::MAX as f64 {
        Ok(Duration::from_nanos(nanos.round() as u64))
    } else {
        Err(Error::invalid_argument(format!("{name} must be finite, not negative, and fit the native duration range")))
    }
}

/// As [`duration_ms`], rejecting zero as well.
pub(crate) fn positive_duration_ms(milliseconds: f64, name: &str) -> Result<Duration, Error> {
    let nanos = milliseconds * 1e6;
    if milliseconds.is_finite() && milliseconds > 0.0 && nanos < u64::MAX as f64 {
        Ok(Duration::from_nanos(nanos.round() as u64))
    } else {
        Err(Error::invalid_argument(format!("{name} must be positive and fit the native duration range")))
    }
}

/// Checks a cubic Bézier curve's control points: every coordinate finite, and
/// `x1` and `x2` within `[0, 1]`.
pub(crate) fn unit_bezier(bezier: mln_unit_bezier, name: &str) -> Result<[f64; 4], Error> {
    let points = [bezier.x1, bezier.y1, bezier.x2, bezier.y2];
    if points.iter().all(|value| value.is_finite())
        && (0.0..=1.0).contains(&bezier.x1)
        && (0.0..=1.0).contains(&bezier.x2)
    {
        Ok(points)
    } else {
        Err(Error::invalid_argument(format!("{name} x values must be within [0, 1] and all values must be finite")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(C)]
    #[derive(Clone, Copy, Debug, PartialEq)]
    struct Options {
        size: u32,
        first: u32,
        second: u64,
    }

    // SAFETY: `size` is first, and the fields are integers.
    unsafe impl Versioned for Options {
        const NAME: &'static str = "options";
        const FIRST_SIZE: usize = 8;
    }

    #[test]
    fn a_read_zeroes_what_an_older_caller_left_out() {
        let older = Options { size: 8, first: 3, second: 9 };
        // SAFETY: a local of the size it declares.
        let read = unsafe { read_sized(&raw const older) }.unwrap();
        assert_eq!(read, Options { size: 8, first: 3, second: 0 });

        let current = Options { size: size_of::<Options>() as u32, ..older };
        // SAFETY: as above.
        assert_eq!(unsafe { read_sized(&raw const current) }.unwrap(), current);
    }

    #[test]
    fn a_read_rejects_a_size_below_the_first_and_null() {
        let small = Options { size: 4, first: 0, second: 0 };
        // SAFETY: a local, and null.
        unsafe {
            assert_eq!(read_sized(&raw const small).unwrap_err().message(), "options.size is too small");
            assert_eq!(read_sized::<Options>(core::ptr::null()).unwrap_err().message(), "options must not be null");
        }
    }

    #[test]
    fn a_write_stays_within_the_callers_size() {
        let value = Options { size: 99, first: 1, second: 2 };
        let mut older = Options { size: 8, first: 0, second: 7 };
        // SAFETY: a local of the size it declares.
        unsafe { write_sized(&raw mut older, &value) }.unwrap();
        assert_eq!(older, Options { size: 8, first: 1, second: 7 });

        let mut current = Options { size: size_of::<Options>() as u32, first: 0, second: 0 };
        // SAFETY: as above.
        unsafe { write_sized(&raw mut current, &value) }.unwrap();
        assert_eq!(current, Options { size: size_of::<Options>() as u32, first: 1, second: 2 });

        let mut small = Options { size: 0, first: 0, second: 0 };
        // SAFETY: as above.
        assert!(unsafe { write_sized(&raw mut small, &value) }.is_err());
    }

    #[test]
    fn fields_select_the_set_members() {
        let fields = Fields::new(0b101, 0b111, "options.fields").unwrap();
        assert_eq!(fields.get(0b001, "a"), Some("a"));
        assert_eq!(fields.get(0b010, "b"), None);
        let error = Fields::new(0b1001, 0b111, "options.fields").unwrap_err();
        assert_eq!(error.message(), "options.fields has unknown bits 0x8");
    }

    #[test]
    fn enum_values_stay_in_range() {
        assert_eq!(enum_value(2, 1..=3, "mode").unwrap(), 2);
        assert_eq!(enum_value(0, 1..=3, "mode").unwrap_err().message(), "mode 0 is out of range");
        assert!(enum_value(4, 1..=3, "mode").is_err());
    }

    #[test]
    fn durations_stay_within_the_native_range() {
        assert_eq!(duration_ms(0.0, "d").unwrap(), Duration::ZERO);
        assert_eq!(duration_ms(1.5, "d").unwrap(), Duration::from_micros(1_500));
        assert_eq!(duration_ms(300.0, "d").unwrap(), Duration::from_millis(300));
        for bad in [-1.0, f64::NAN, f64::INFINITY, 1e300, u64::MAX as f64 / 1e6] {
            assert!(duration_ms(bad, "d").is_err(), "{bad}");
        }
        assert!(positive_duration_ms(0.0, "d").is_err());
        assert_eq!(positive_duration_ms(2.5, "d").unwrap(), Duration::from_micros(2_500));
    }

    #[test]
    fn unit_beziers_check_finite_and_x_bounds() {
        let valid = mln_unit_bezier { x1: 0.1, y1: -0.5, x2: 0.9, y2: 1.5 };
        assert_eq!(unit_bezier(valid, "easing").unwrap(), [0.1, -0.5, 0.9, 1.5]);
        for bad in [
            mln_unit_bezier { x1: -0.1, ..valid },
            mln_unit_bezier { x2: 1.1, ..valid },
            mln_unit_bezier { y1: f64::NAN, ..valid },
            mln_unit_bezier { y2: f64::INFINITY, ..valid },
        ] {
            assert!(unit_bezier(bad, "easing").is_err());
        }
    }
}

//! The IDs of users, groups and processes, which credentials hold.

use std::num::NonZero;

/// The ID of a user.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Uid(u32);

impl Uid {
    /// The user ID `raw`.
    pub const fn from_raw(raw: u32) -> Self {
        Self(raw)
    }

    /// The ID, as a number.
    pub const fn as_raw(self) -> u32 {
        self.0
    }
}

/// The ID of a group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Gid(u32);

impl Gid {
    /// The group ID `raw`.
    pub const fn from_raw(raw: u32) -> Self {
        Self(raw)
    }

    /// The ID, as a number.
    pub const fn as_raw(self) -> u32 {
        self.0
    }
}

/// The ID of a process, which is nonzero and fits in a `pid_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Pid(NonZero<u32>);

impl Pid {
    /// The process ID `raw`, or `None` if it is 0 or above `i32::MAX`, the largest that a `pid_t`
    /// holds.
    pub const fn from_raw(raw: u32) -> Option<Self> {
        if raw > MAX_PID {
            return None;
        }

        match NonZero::new(raw) {
            Some(raw) => Some(Self(raw)),
            None => None,
        }
    }

    /// The ID, as a number.
    pub const fn as_raw(self) -> u32 {
        self.0.get()
    }
}

/// The largest process ID that a `pid_t`, their type in the C library, holds.
const MAX_PID: u32 = libc::pid_t::MAX.unsigned_abs();

#[cfg(test)]
mod tests {
    use super::Pid;

    /// A process ID is any number above 0 that a `pid_t` holds.
    #[test]
    fn ids_of_processes_are_those_that_a_process_can_have() {
        let max = i32::MAX.unsigned_abs();
        for raw in [1, 4242, max] {
            assert_eq!(Pid::from_raw(raw).map(Pid::as_raw), Some(raw));
        }
        for raw in [0, max + 1, u32::MAX] {
            assert_eq!(Pid::from_raw(raw), None);
        }
    }
}

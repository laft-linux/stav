//! Lists of offsets that take little memory.

/// A list of offsets. It holds them in 32 bits each until one of them does not
/// fit, and from then on in full width, so that a text of any size works.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Numbers {
    /// Every number so far fits in 32 bits.
    Narrow(Vec<u32>),
    /// Some number needed more than 32 bits.
    Wide(Vec<usize>),
}

impl Default for Numbers {
    fn default() -> Self {
        Self::Narrow(Vec::new())
    }
}

impl Numbers {
    /// Returns the number at `index`.
    ///
    /// # Panics
    ///
    /// Panics if `index` is out of bounds, as indexing a slice does.
    pub(crate) fn get(&self, index: usize) -> usize {
        match self {
            Self::Narrow(list) => list[index] as usize,
            Self::Wide(list) => list[index],
        }
    }

    pub(crate) fn push(&mut self, number: usize) {
        if let Self::Narrow(list) = self
            && let Ok(number) = u32::try_from(number)
        {
            list.push(number);
        } else {
            self.widen().push(number);
        }
    }

    #[cold]
    fn widen(&mut self) -> &mut Vec<usize> {
        if let Self::Narrow(list) = self {
            *self = Self::Wide(list.iter().map(|&number| number as usize).collect());
        }
        match self {
            Self::Wide(list) => list,
            Self::Narrow(_) => unreachable!("the list was widened above"),
        }
    }
}

#[cfg(test)]
#[path = "numbers_tests.rs"]
mod tests;

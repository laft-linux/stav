//! Lists of offsets and indexes that take little memory.

/// A list of offsets or indexes. It holds them in 32 bits each until one of
/// them does not fit, and from then on in full width, so that a text of any
/// size works.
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
    pub(crate) fn with_capacity(capacity: usize) -> Self {
        Self::Narrow(Vec::with_capacity(capacity))
    }

    /// Returns a list of `len` zeros.
    pub(crate) fn zeros(len: usize) -> Self {
        Self::Narrow(vec![0; len])
    }

    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Narrow(list) => list.len(),
            Self::Wide(list) => list.len(),
        }
    }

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

    /// Replaces the number at `index`.
    ///
    /// # Panics
    ///
    /// Panics if `index` is out of bounds, as indexing a slice does.
    pub(crate) fn set(&mut self, index: usize, number: usize) {
        if let Self::Narrow(list) = self
            && let Ok(number) = u32::try_from(number)
        {
            list[index] = number;
        } else {
            self.widen()[index] = number;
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

    pub(crate) fn extend(&mut self, numbers: impl IntoIterator<Item = usize>) {
        let mut numbers = numbers.into_iter();
        if let Self::Narrow(list) = self {
            for number in numbers.by_ref() {
                let Ok(narrow) = u32::try_from(number) else {
                    self.push(number);
                    break;
                };
                list.push(narrow);
            }
        }
        for number in numbers {
            self.push(number);
        }
    }

    pub(crate) fn pop(&mut self) {
        match self {
            Self::Narrow(list) => drop(list.pop()),
            Self::Wide(list) => drop(list.pop()),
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

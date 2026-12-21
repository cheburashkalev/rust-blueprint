pub trait RandomNumberEngine: PartialEq {
    /// Type of the generated values.
    type ResultType;
    /// Type of the generator state.
    type StateType;
    /// Sets the current state of the engine.
    fn seed(&mut self, seed: Option<Self::StateType>);
    /// Gets the generator state.
    fn state(&self) -> Self::StateType;
    /// Advances the engine's state and returns the generated value.
    fn get(&mut self) -> Self::ResultType;
    /// Advances the engine's state by \a z steps.
    fn discard(&mut self, z: usize);
    /// Gets the smallest possible value in the output range.
    const MIN: Self::ResultType;
    /// Gets the largest possible value in the output range.
    const MAX: Self::ResultType;
}

#[derive(Debug)]
pub struct PCG32Fast {
    state: <Self as RandomNumberEngine>::StateType,
}

impl RandomNumberEngine for PCG32Fast {
    type ResultType = u32;
    type StateType = u64;

    const MIN: Self::ResultType = Self::ResultType::MIN;
    const MAX: Self::ResultType = Self::ResultType::MAX;

    fn seed(&mut self, seed: Option<Self::StateType>) {
        self.state = Self::mangle_seed(seed);
    }

    fn state(&self) -> Self::StateType {
        self.state
    }

    fn get(&mut self) -> Self::ResultType {
        let old_state = self.state;
        self.advance();
        Self::output(old_state)
    }

    fn discard(&mut self, z: usize) {
        for _ in 0..z {
            self.advance();
        }
        // TODO: self.state *= integral_pow_overflow(Self::MULTIPLIER, z);
    }
}

// NOTE: This could be improved with inherent_associated_types which is not implemented yet.
impl PCG32Fast {
    const MULTIPLIER: u64 = 6364136223846793005;
    const DEFAULT_SEED: <PCG32Fast as RandomNumberEngine>::StateType = 0xcafef00dd15ea5e5;

    /// Constructs the engine with a default or optionally given seed.
    pub fn new(seed: Option<<PCG32Fast as RandomNumberEngine>::StateType>) -> Self {
        Self {
            state: Self::mangle_seed(seed),
        }
    }

    fn mangle_seed(
        seed: Option<<PCG32Fast as RandomNumberEngine>::StateType>,
    ) -> <PCG32Fast as RandomNumberEngine>::StateType {
        type StateType = <PCG32Fast as RandomNumberEngine>::StateType;
        seed.unwrap_or(Self::DEFAULT_SEED) | (3 as StateType)
    }

    fn advance(&mut self) {
        self.state = self.state.wrapping_mul(Self::MULTIPLIER);
    }

    // XSH RS -- high xorshift, followed by a random shift
    #[allow(clippy::int_plus_one, clippy::bool_to_int_with_if)]
    const fn output(
        state: <PCG32Fast as RandomNumberEngine>::StateType,
    ) -> <PCG32Fast as RandomNumberEngine>::ResultType {
        type ResultType = <PCG32Fast as RandomNumberEngine>::ResultType;
        type StateType = <PCG32Fast as RandomNumberEngine>::StateType;
        const BITS: u8 = StateType::BITS as u8;
        const XTYPEBITS: u8 = ResultType::BITS as u8;
        const SPAREBITS: u8 = BITS - XTYPEBITS;
        const OPBITS: u8 = if SPAREBITS - 5 >= 64 {
            5
        } else if SPAREBITS - 4 >= 32 {
            4
        } else if SPAREBITS - 3 >= 16 {
            3
        } else if SPAREBITS - 2 >= 4 {
            2
        } else if SPAREBITS - 1 >= 1 {
            1
        } else {
            0
        };
        const MASK: u8 = (1 << OPBITS) - 1;
        const MAXRANDSHIFT: u8 = MASK;
        const TOPSPARE: u8 = OPBITS;
        const BOTTOMSPARE: u8 = SPAREBITS - TOPSPARE;
        const XSHIFT: u8 = TOPSPARE + (XTYPEBITS + MAXRANDSHIFT) / 2;
        let rshift: u8 = if OPBITS != 0 {
            (state >> (BITS - OPBITS)) as u8 & MASK
        } else {
            0
        };
        ((state ^ (state >> XSHIFT)) >> (BOTTOMSPARE - MAXRANDSHIFT + rshift)) as ResultType
    }

    //fn wrapped(&self) -> bool {
    //    self.state == 3
    //}
}

impl std::cmp::PartialEq for PCG32Fast {
    /// Compares the internal states of two pseudo-random number engines.
    fn eq(&self, other: &Self) -> bool {
        self.state == other.state
    }
}

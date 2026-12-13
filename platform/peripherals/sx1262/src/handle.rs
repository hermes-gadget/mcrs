//! lora-phy consumes all peripherals even on constructor failure. Keep one
//! dormant handle per peripheral in Sx1262 until initialization succeeds.
//! Only the driver's handle performs I/O; the dormant copies are never used
//! during an attempt. Separate cells allow an IRQ wait alongside other pins.
use alloc::rc::Rc;
use core::cell::RefCell;
use embedded_hal::digital::{self, OutputPin};
use embedded_hal_async::{
    delay::DelayNs,
    digital::Wait,
    spi::{self, Operation, SpiDevice},
};

pub(super) struct Handle<T>(Rc<RefCell<T>>);

impl<T> Handle<T> {
    pub(super) fn new(value: T) -> Self {
        Self(Rc::new(RefCell::new(value)))
    }
}

impl<T> Clone for Handle<T> {
    fn clone(&self) -> Self {
        Self(Rc::clone(&self.0))
    }
}

impl<T: digital::ErrorType> digital::ErrorType for Handle<T> {
    type Error = T::Error;
}

impl<T: OutputPin> OutputPin for Handle<T> {
    fn set_low(&mut self) -> Result<(), Self::Error> {
        self.0.borrow_mut().set_low()
    }
    fn set_high(&mut self) -> Result<(), Self::Error> {
        self.0.borrow_mut().set_high()
    }
}

impl<T: Wait> Wait for Handle<T> {
    async fn wait_for_high(&mut self) -> Result<(), Self::Error> {
        self.0.borrow_mut().wait_for_high().await
    }
    async fn wait_for_low(&mut self) -> Result<(), Self::Error> {
        self.0.borrow_mut().wait_for_low().await
    }
    async fn wait_for_rising_edge(&mut self) -> Result<(), Self::Error> {
        self.0.borrow_mut().wait_for_rising_edge().await
    }
    async fn wait_for_falling_edge(&mut self) -> Result<(), Self::Error> {
        self.0.borrow_mut().wait_for_falling_edge().await
    }
    async fn wait_for_any_edge(&mut self) -> Result<(), Self::Error> {
        self.0.borrow_mut().wait_for_any_edge().await
    }
}

impl<T: spi::ErrorType> spi::ErrorType for Handle<T> {
    type Error = T::Error;
}

impl<T: SpiDevice<u8>> SpiDevice<u8> for Handle<T> {
    async fn transaction(&mut self, ops: &mut [Operation<'_, u8>]) -> Result<(), Self::Error> {
        self.0.borrow_mut().transaction(ops).await
    }
}

impl<T: DelayNs> DelayNs for Handle<T> {
    async fn delay_ns(&mut self, ns: u32) {
        self.0.borrow_mut().delay_ns(ns).await
    }
    async fn delay_us(&mut self, us: u32) {
        self.0.borrow_mut().delay_us(us).await
    }
    async fn delay_ms(&mut self, ms: u32) {
        self.0.borrow_mut().delay_ms(ms).await
    }
}

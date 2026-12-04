// SPDX-FileCopyrightText: 2026 Wladimir Palant https://palant.info/
//
// SPDX-License-Identifier: GPL-3.0-or-later

use super::Component;

/// This type combines the senders for the component’s input and output channels.
#[derive(Debug)]
pub struct ComponentSender<T: Component + ?Sized> {
    pub(crate) input_sender: async_channel::Sender<T::Input>,
    pub(crate) output_sender: async_channel::Sender<T::Output>,
}

impl<T: Component> Clone for ComponentSender<T> {
    fn clone(&self) -> Self {
        ComponentSender {
            input_sender: self.input_sender.clone(),
            output_sender: self.output_sender.clone(),
        }
    }
}

impl<T: Component> ComponentSender<T> {
    /// Sends a message to the component’s input channel, will panick on error. In asynchronous
    /// contexts where the receiving end might have gone away it is better to call
    /// [try_input() method](#method.try_input).
    pub fn input(&self, msg: T::Input) {
        self.try_input(msg)
            .expect("Something is wrong, input channel isn't writable");
    }

    /// Sends a message to the component’s input channel.
    pub fn try_input(&self, msg: T::Input) -> Result<(), async_channel::TrySendError<T::Input>> {
        self.input_sender.try_send(msg)
    }

    /// Sends a message to the component’s output channel, will panick on error. In asynchronous
    /// contexts where the receiving end might have gone away it is better to call
    /// [try_output() method](#method.try_output).
    pub fn output(&self, msg: T::Output) {
        self.try_output(msg)
            .expect("Something is wrong, output channel isn't writable");
    }

    /// Sends a message to the component’s output channel.
    pub fn try_output(&self, msg: T::Output) -> Result<(), async_channel::TrySendError<T::Output>> {
        self.output_sender.try_send(msg)
    }
}

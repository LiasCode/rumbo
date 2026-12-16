//! How a person reaches rumbo. A front end is the program a person uses: it
//! sends objectives and shows what the agent does. This layer is the host's
//! side of it: the connection that speaks the Agent Frontend Protocol with
//! a front end ([`Connection`]), what the host does for one ([`Host`]), and
//! each run a front end asks for ([`Run`]), which is what the loop of the
//! core reports to and hears from, so the loop never knows what kind of
//! front end is attached. A front end the host starts itself is a
//! [`Process`], given its ends of the protocol besides the terminal.
//!
//! The protocol is specified in `docs/frontend-protocol.md`.

mod connection;
mod dialog;
mod host;
mod os;
mod process;
mod run;
mod teller;
mod wire;

pub use connection::{Connection, FrontendError, Handle};
pub use host::{Finished, Host, Invocation, Owner, Work};
pub use process::{Ends, Process, start};
pub use run::Run;
pub use teller::Teller;
pub use wire::{
    Attached, Described, Event, ExtensionOffer, History, HostResult, Item, Past, ProcessRole,
    ProcessUse, RunParams, SOURCE_EXTENSION, SOURCE_HOST, SOURCE_PROVIDER, State, Status, VERSION,
};

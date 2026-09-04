# coding: utf-8
"""The sending side of the capture-event protocol.

A gate failure, a blocked hook or a red CI job is an event someone should
look at. `emit_event.py` POSTs it to the daemon's `/capture/event` receiver,
where it lands in `insights_staging` as untrusted, quarantined data. The
trust boundary is the promotion gate (the Disposition Engine), not this
package.

Nothing here reads a transcript, runs on a timer, or asks a model what a
session meant. The agent builds the ledger.
"""

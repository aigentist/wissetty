# 0046: The delivery of messages stops while the user changes one

- **Date:** 2027-01-01
- **Status:** in force
- **Source:** [#441](https://github.com/aigentist/wissetty/issues/441)

## Decision

Messages that the agent does not have yet stay visible in the footer. `Tab` opens one of them to change or withdraw it. While this input is open, the agent gets no message. A message that is already on its way is marked as `Sending` and cannot be changed.

This extends [0028](0028-2026-12-30-messages-while-working.md).

## Reasons

- The queue checks for an open input and takes the next message under one lock. The position of a message cannot change during the edit, so messages need no ids.
- Letters start a new message, the arrows and `Enter` belong to the list of agents, and `Ctrl` keys belong to the terminal. `Tab` was free.
- A message on its way stays in the queue until the conversation is saved, so an error can show it again.

## Rejected

- **Taking the message out of the queue during the edit:** later messages could overtake it, and an error could lose it.

# An unread message reaches an idle Agent SDK banto without waiting for its next turn

Date: 2026-12-31. PR: #<n>

## Context

An SDK banto got its unread messages only when its host reported a change to idle (`sdk::after_idle`). The host does not
report the same state twice, so a message written while the banto was already idle waited for the next turn that
something else started. A `post` sends its message once by itself. Two cases had nothing:

- `bnt finish` wrote its info with the wake mark, and nothing sent it. In the real data, 181 of 183 finish infos written
  while the banto was idle did not arrive within 2 seconds, and the longest wait was 302 minutes. Of the
  `post info --wake` messages, 98 of 100 did arrive.
- A `post` whose one send failed (another delivery held the lock, or the socket did not answer) was not sent again. When
  the lock was held, the failure left no row, so nobody could count it.

It has been so since the first version.

## Decision

- **(a) `finish` sends its info.** `done`, `hold` and `wait` call `deliver::deliver_posted` right after the write, before
  the worktrees go and before the lead's terminal closes, and print the `Delivery:` line. A failed send changes neither
  the result nor the exit code, also when the banto waits for a permission (`post` ends with exit 10 there).
- **(b) The tick gives the unread messages, as its first reason** (`wake::Surface::Sdk`). It uses the same path as the
  report of idle (`deliver::redeliver`): the lock, a second look at what was sent, one input for all, and the `sent` row
  only after the host took the input. When the messages were read meanwhile, the next reason gets its turn.
- Both are there because they do different things. (b) alone bounds the wait, whatever failed before it (a dead writer, a
  held lock, a silent socket, a finish run again on a closed job). (a) makes the usual case immediate instead of up to
  60 seconds.
- **A send to the banto tries a held lock again for 3 seconds** (`deliver::BANTO_LOCK_RETRY_MS`), then gives up. A free
  lock is taken with no pause. Sends to leads, workers and reviewers give up at once, as before.
- **A send that gives up on the lock leaves a `busy` row**, for every recipient. `Pending` does not count it (`attempts`,
  `last_at`, `last_result`), so the redelivery steps to the other roles stay as they were. A message that the holder of
  the lock delivered meanwhile gets no such row.
- **On the usage limit the tick writes no row.** It is a hold, not a failure, and it would add a row every minute for
  hours. Every other failure keeps its row, also from the tick.
- **The period stays 60 seconds.** With (a), the tick is only for sends that failed. The rows now show how often that
  happens, so the period can be looked at again with numbers.
- The Notification hook hands its notice for an SDK banto to a child (`permnotice::deliver`, as the waiting hook does).
  The hook may run for 10 seconds; the host alone may take 10, and the retry adds 3.

The model (`spec/Wake.qnt`) was changed first. `SdkIdle` is now one report for each change to idle, and a failed report
is spent; before, the model could repeat it, which hid the fault. The writer sends once (`WriterSend`), and the tick
gives every undelivered unread message first and marks it after the host took it (`SdkTick`). The new property
`UnreadWokenWithinK` guards the wait with `K_UNREAD = 12` steps (the smallest that holds). Its broken variant
`WakeUnreadNoTick`, the tick without unread messages, breaks it in 3 steps. The tick alone gives this bound. With the old
`SdkIdle` the new property passes on the old code too, so the change to `SdkIdle` is what finds the fault. That `finish`
sends is guarded by `tests/idle_banto.rs`, not by the model.

## Options not chosen

- Only (a): a send that fails still waits for the next turn.
- Only (b): every finish would wait up to 60 seconds.
- A shorter period: more processes all day for a rare case, with no numbers yet that ask for it.
- The host reports idle again and again: each report also passes start texts and asks, and the tick already runs.
- Send in the common end of every command (`flush_own`): it runs after `finish` closed its own terminal, so it can be
  cut off.
- Wait for the lock with no limit: a host that does not answer would hold the writer too.

## Unverified

- From reading the code only: when the start text of a new conversation does not pass (`pass_first_prompt`),
  `prompt_first` holds back every send and tick until the next report of idle, which an idle host does not give. Each
  tick then adds a `deferred` row. Not fixed here.
- A death after the host took the input and before the `sent` row wakes the banto twice, as for the other reasons. The
  model leaves this out, and also the retry on the lock.
- When the registration is the hc address of the conversation (a ledger of an old register), messages still do not
  arrive; `status` shows it (`context::banto_unreachable`). The tick goes on to its other reasons.
- How often the lock is held for more than 3 seconds in daily use; the `busy` rows will show it.

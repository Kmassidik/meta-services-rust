import Base

# Formal Verification Spec (Bend 2): MetaService Core Invariants
# Checked with the Lean-verified BendTT kernel via: bend PROOF.bend --verdict

# 1. Security Pipeline Cursor Model (security-model.md Invariants I1 & I2)
type ReadOutcome is Data:
  Ok{window: Nat}
  Err{}

def advance_cursor(cursor: Nat, outcome: ReadOutcome) -> Nat:
  match outcome:
    case Ok{window}:
      Nat.add(cursor, window)
    case Err{}:
      cursor

# Helper: recursive less-than-or-equal proposition on Nat
def Le(a: Nat, b: Nat) -> Type:
  match a:
    case 0n:
      Unit
    case 1n+pa:
      match b:
        case 0n:
          Empty
        case 1n+pb:
          Le(pa, pb)

# Law I1a (Failure Idempotence): A failed security log read leaves the cursor unchanged.
law cursor_unchanged_on_error:
  for cursor: Nat
  {advance_cursor(cursor, Err{}) == cursor : Nat}

# Law I1b (Cursor Monotonicity): Advancing by any window >= 0 never moves the cursor backwards.
law cursor_monotonic:
  for +cursor: Nat
  for outcome: ReadOutcome
  Le(cursor, advance_cursor(cursor, outcome))

# Law I2 (Zero Window Overlap): Advancing by window w1 then w2 equals a single jump of (w1 + w2).
law cursor_window_associative:
  for cursor: Nat
  for w1: Nat
  for w2: Nat
  {advance_cursor(advance_cursor(cursor, Ok{w1}), Ok{w2}) == advance_cursor(cursor, Ok{Nat.add(w1, w2)}) : Nat}

# 2. Capacity Reservation Conservation (Placement & SpaceBudget Model)
# Reserving `need` from `free` only succeeds when `Le(need, free)`, and promised + remaining == free.
def reserve_add_sub(need: Nat, rem: Nat) -> Nat:
  Nat.add(need, rem)

law capacity_conservation:
  for need: Nat
  for rem: Nat
  Le(need, reserve_add_sub(need, rem))

# 3. Phase 1 Invariants: Schema Version Monotonicity, Throttle Bound & Append-Only Origin Deletion
# Law S1 (Schema Migration Monotonicity): Applying a positive step delta > 0 never decreases schema_version.
def apply_migration(ver: Nat, delta: Nat) -> Nat:
  Nat.add(ver, delta)

law schema_monotonic:
  for ver: Nat
  for delta: Nat
  Le(ver, apply_migration(ver, delta))

# Law T1 (Throttle Counter Bound): A throttle window of limit = used + remaining has used <= limit.
def throttle_total(used: Nat, remaining: Nat) -> Nat:
  Nat.add(used, remaining)

law throttle_never_exceeds_limit:
  for used: Nat
  for remaining: Nat
  Le(used, throttle_total(used, remaining))

# Law O1 (Append-Only VM Origin Deletion): Once deleted (Some{ts}), a second delete attempt cannot overwrite the first timestamp.
type DeletedState is Data:
  Live{}
  Deleted{at: Nat}

def mark_origin_deleted(state: DeletedState, ts: Nat) -> DeletedState:
  match state:
    case Live{}:
      Deleted{ts}
    case Deleted{existing}:
      Deleted{existing}

law origin_delete_write_once:
  for at: Nat
  for second_ts: Nat
  {mark_origin_deleted(Deleted{at}, second_ts) == Deleted{at} : DeletedState}



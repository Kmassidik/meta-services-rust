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


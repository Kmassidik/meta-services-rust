import Base
import ./LAWS.bend as Laws

def le_refl(n: Nat) -> Laws.Le(n, n):
  match n:
    case 0n:
      Unit{}
    case 1n+p:
      le_refl(p)

def le_add_right(n: Nat, w: Nat) -> Laws.Le(n, Nat.add(n, w)):
  match n:
    case 0n:
      Unit{}
    case 1n+p:
      le_add_right(p, w)

def add_assoc(a: Nat, b: Nat, c: Nat) -> {Nat.add(Nat.add(a, b), c) == Nat.add(a, Nat.add(b, c)) : Nat}:
  match a:
    case 0n:
      {==}
    case 1n+pa:
      %add_assoc(pa, b, c) : {1n+Nat.add(Nat.add(pa, b), c) == 1n+_ : Nat}
      {==}

def Laws.cursor_unchanged_on_error(cursor):
  {==}

def Laws.cursor_monotonic(cursor, outcome):
  match outcome:
    case Laws.Ok{w}:
      le_add_right(cursor, w)
    case Laws.Err{}:
      le_refl(cursor)

def Laws.cursor_window_associative(cursor, w1, w2):
  add_assoc(cursor, w1, w2)

def Laws.capacity_conservation(need, rem):
  le_add_right(need, rem)

def Laws.schema_monotonic(ver, delta):
  le_add_right(ver, delta)

def Laws.throttle_never_exceeds_limit(used, remaining):
  le_add_right(used, remaining)

def Laws.origin_delete_write_once(at, second_ts):
  {==}



(* Same program as fusion.hvm: booleans as functions, `not` applied 2^n times. *)
let t a _ = a
let not_ b a c = b c a
let twice g x = g (g x)
let rec pow2 n f = if n = 0 then f else twice (pow2 (n-1) f)
let () = let n = int_of_string Sys.argv.(1) in Printf.printf "%d\n" ((pow2 n not_) t 1 0)

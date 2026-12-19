(* Same search as synth.hvm, as a plain strict program: enumerate every candidate and test it. *)
type e = X | One | Two | Add of e * e | Mul of e * e
let rec eval e x = match e with
  | X -> x | One -> 1 | Two -> 2
  | Add (a, b) -> (eval a x + eval b x) land 0xFFFFFFFF
  | Mul (a, b) -> (eval a x * eval b x) land 0xFFFFFFFF
let leaves = [X; One; Two]
let rec gen d k = (* calls k on every candidate of depth <= d, lazily *)
  List.iter k leaves;
  if d > 0 then
    gen (d-1) (fun a -> gen (d-1) (fun b -> k (Add (a, b))));
  if d > 0 then
    gen (d-1) (fun a -> gen (d-1) (fun b -> k (Mul (a, b))))
let () =
  let found = ref 0 and tried = ref 0 in
  gen (int_of_string Sys.argv.(1)) (fun e ->
    incr tried;
    if eval e 2 = 13 && eval e 3 = 34 && eval e 4 = 73 then incr found);
  Printf.printf "tried %d, found %d\n" !tried !found

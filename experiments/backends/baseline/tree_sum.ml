type tree = Leaf of int | Node of tree * tree
let rec gen d x = if d = 0 then Leaf x else Node (gen (d-1) (x*2), gen (d-1) (x*2+1))
let rec sum = function Leaf x -> x | Node (l, r) -> (sum l + sum r) land 0xFFFFFFFF
let () = Printf.printf "%d\n" (sum (gen (int_of_string Sys.argv.(1)) 0))

local function safe(q, d, xs)
  while xs do
    local x = xs[1]
    if q == x or q == x + d or q == x - d then return false end
    d = d + 1; xs = xs[2]
  end
  return true
end
local function place(n, row, board)
  if row == 0 then return 1 end
  local acc = 0
  for q = 1, n do if safe(q, 1, board) then acc = acc + place(n, row - 1, {q, board}) end end
  return acc
end
print(place(10, 10, nil))

local function grow(n) if n == 0 then return nil end return {grow(n-1), n, grow(n-1)} end
local function bump(t) if not t then return nil end return {bump(t[1]), t[2] + 1, bump(t[3])} end
local function insert(t, x)
  if not t then return {nil, x, nil} end
  local v = t[2]
  if x < v then return {insert(t[1], x), v, t[3]} elseif x > v then return {t[1], v, insert(t[3], x)} else return t end
end
local function total(t) if not t then return 0 end return total(t[1]) + t[2] + total(t[3]) end
local a = grow(15)
for _ = 1, 40 do a = bump(a) end
local b = nil
for n = 100000, 1, -1 do b = insert(b, (n * 7919) % 20011) end
print(string.format("%d %d", total(a), total(b)))

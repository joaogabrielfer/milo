local function fib(n) if n < 2 then return n else return fib(n-1) + fib(n-2) end end
local function ack(m, n)
  if m == 0 then return n + 1 elseif n == 0 then return ack(m-1, 1) else return ack(m-1, ack(m, n-1)) end
end
print(fib(27) .. " " .. ack(2, 500))

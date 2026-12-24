local acc, n = 0, 3000000
while n ~= 0 do acc = acc + n; n = n - 1 end
local i, steps = 0, 0
while i < 6000000 do i = i + 2; steps = steps + 1 end
local even, k = true, 3000000
while k ~= 0 do even = not even; k = k - 1 end
print(string.format("%d %d %s", acc, steps * 2, even and "True" or "False"))

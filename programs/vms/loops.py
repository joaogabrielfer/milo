def main():
    acc, n = 0, 3000000
    while n != 0: acc += n; n -= 1
    i = steps = 0
    while i < 6000000: i += 2; steps += 1
    even, k = True, 3000000
    while k != 0: even = not even; k -= 1
    print(acc, steps * 2, even)
main()

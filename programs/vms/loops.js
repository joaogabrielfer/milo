(() => {
let acc = 0, n = 3000000;
while (n !== 0) { acc += n; n--; }
let i = 0, steps = 0;
while (i < 6000000) { i += 2; steps++; }
let even = true, k = 3000000;
while (k !== 0) { even = !even; k--; }
console.log(`${acc} ${steps * 2} ${even ? "True" : "False"}`);
})();

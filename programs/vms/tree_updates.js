const grow = n => n === 0 ? null : [grow(n-1), n, grow(n-1)];
const bump = t => t === null ? null : [bump(t[0]), t[1] + 1, bump(t[2])];
const insert = (t, x) => t === null ? [null, x, null] : x < t[1] ? [insert(t[0], x), t[1], t[2]] : x > t[1] ? [t[0], t[1], insert(t[2], x)] : t;
const total = t => t === null ? 0 : total(t[0]) + t[1] + total(t[2]);
let a = grow(15);
for (let i = 0; i < 40; i++) a = bump(a);
let b = null;
for (let n = 100000; n > 0; n--) b = insert(b, (n * 7919) % 20011);
console.log(total(a) + " " + total(b));

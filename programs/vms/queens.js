const safe = (q, d, xs) => {
  while (xs) { const x = xs[0]; if (q === x || q === x + d || q === x - d) return false; d++; xs = xs[1]; }
  return true;
};
const place = (n, row, board) => {
  if (row === 0) return 1;
  let acc = 0;
  for (let q = 1; q <= n; q++) if (safe(q, 1, board)) acc += place(n, row - 1, [q, board]);
  return acc;
};
console.log(place(10, 10, null));

const fib = n => n < 2 ? n : fib(n-1) + fib(n-2);
const ack = (m, n) => m === 0 ? n + 1 : n === 0 ? ack(m-1, 1) : ack(m-1, ack(m, n-1));
console.log(fib(27) + " " + ack(2, 500));

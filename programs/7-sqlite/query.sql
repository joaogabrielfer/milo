CREATE TABLE people (id INTEGER PRIMARY KEY, name TEXT, city INTEGER, born INTEGER);
CREATE TABLE cities (id INTEGER PRIMARY KEY, name TEXT);
INSERT INTO cities VALUES (0, 'Recife'), (1, 'Lisbon'), (2, 'Kyoto'), (3, 'Oslo');
WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 300)
INSERT INTO people SELECT i, 'person ' || (i * 7919 % 1009), i % 4, 1950 + i * 31 % 60 FROM n;
CREATE INDEX by_born ON people (born, city);
SELECT c.name, count(*), min(p.born), max(p.born), sum(p.id) FROM people p JOIN cities c ON c.id = p.city GROUP BY c.id ORDER BY c.name;
SELECT name, born FROM people WHERE born BETWEEN 1960 AND 1962 AND name LIKE '%7' ORDER BY born, name LIMIT 5;
BEGIN;
UPDATE people SET born = born + 1 WHERE city = (SELECT id FROM cities WHERE name = 'Kyoto');
DELETE FROM people WHERE id % 10 = 0;
COMMIT;
SELECT count(*), sum(born), group_concat(DISTINCT city) FROM people;
SELECT upper(substr(name, 1, 1)) || length(name), hex(name), typeof(born) FROM people ORDER BY id DESC LIMIT 2;
PRAGMA integrity_check;

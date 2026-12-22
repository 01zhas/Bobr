-- Synthetic data for docs/bobr/smoke-sqlite.md
CREATE TABLE smoke (id INTEGER PRIMARY KEY, txt TEXT, bin BLOB);
INSERT INTO smoke VALUES
    (1, 'Привет', X'000AFF01'),
    (2, NULL, NULL),
    (3, '', X''),
    (4, 'a,b', X'00'),
    (5, 'say "hi"', X'FF'),
    (6, 'line 1' || char(10) || 'line 2', X'0A'),
    (7, '=1+1', X'3D'),
    (8, '😀', X'F09F9880');

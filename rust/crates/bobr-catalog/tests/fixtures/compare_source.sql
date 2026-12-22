CREATE SCHEMA "Sales";
CREATE SEQUENCE "Sales".order_no START WITH 100 INCREMENT BY 5;
CREATE TABLE "Sales"."Order" (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    "Total" numeric(12,2) NOT NULL DEFAULT 0,
    number bigint DEFAULT nextval('"Sales".order_no'),
    last_line bigint,
    note text COLLATE "C",
    doubled numeric(14,2) GENERATED ALWAYS AS ("Total" * 2) STORED,
    CONSTRAINT "positive total" CHECK ("Total" >= 0)
);
-- A cycle of foreign keys
CREATE TABLE "Sales".line (
    id serial PRIMARY KEY,
    order_id bigint NOT NULL REFERENCES "Sales"."Order" (id),
    "a""b" text
);
ALTER TABLE "Sales"."Order" ADD CONSTRAINT last_line_fk FOREIGN KEY (last_line) REFERENCES "Sales".line (id);
CREATE INDEX line_order ON "Sales".line (order_id) WHERE order_id > 0;
CREATE TABLE public.event (at date NOT NULL, kind text) PARTITION BY RANGE (at);
CREATE TABLE public.event_2026 PARTITION OF public.event FOR VALUES FROM ('2026-01-01') TO ('2027-01-01');
CREATE INDEX event_kind ON public.event (kind);
CREATE FUNCTION public.twice(x numeric) RETURNS numeric LANGUAGE sql AS 'SELECT x * 2';
CREATE VIEW public.z_totals AS SELECT id, public.twice("Total") AS total FROM "Sales"."Order";
CREATE VIEW public.a_big_totals AS SELECT * FROM public.z_totals WHERE total > 10;
GRANT SELECT ON public.a_big_totals TO reader;
GRANT SELECT, INSERT ON "Sales".line TO reader;

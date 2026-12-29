-- search_path is pg_catalog. Resolve names and expressions in the same snapshot.
WITH tab AS (
    SELECT c.oid, format('%I.%I', n.nspname, c.relname) AS target, c.relname,
           c.relpersistence, obj_description(c.oid, 'pg_class') AS note
    FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE n.nspname = $1 AND c.relname = $2 AND c.relkind = 'r'
      AND NOT EXISTS (SELECT FROM pg_inherits h WHERE h.inhrelid = c.oid OR h.inhparent = c.oid)
), cols AS (
    SELECT a.attnum, quote_ident(a.attname) AS col, a.attnotnull, a.attidentity, a.attgenerated,
           format_type(a.atttypid, a.atttypmod) || repeat('[]', greatest(0, a.attndims-1)) AS ty,
           CASE WHEN a.attcollation <> 0 AND a.attcollation <> t.typcollation
                THEN ' COLLATE ' || a.attcollation::regcollation::text ELSE '' END AS coll,
           pg_get_expr(d.adbin, d.adrelid) AS expr, col_description(tab.oid,a.attnum) AS note,
           pg_get_serial_sequence(tab.target, a.attname) AS seq,
           tab.relname || '_' || a.attname || '_seq' AS default_name
    FROM tab JOIN pg_attribute a ON a.attrelid = tab.oid
    JOIN pg_type t ON t.oid = a.atttypid
    LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
    WHERE a.attnum > 0 AND NOT a.attisdropped
), fields AS (
    SELECT cols.*,
           CASE WHEN s.seqrelid IS NULL OR (
                s.seqstart = 1 AND s.seqincrement = 1 AND s.seqmin = 1
                AND s.seqcache = 1 AND NOT s.seqcycle AND
                s.seqmax = CASE ty WHEN 'smallint' THEN 32767 WHEN 'integer' THEN 2147483647
                              ELSE 9223372036854775807 END)
           THEN '' ELSE format('START WITH %s INCREMENT BY %s MINVALUE %s MAXVALUE %s CACHE %s %s',
                s.seqstart, s.seqincrement, s.seqmin, s.seqmax, s.seqcache,
                CASE WHEN s.seqcycle THEN 'CYCLE' ELSE 'NO CYCLE' END) END AS opts,
           CASE WHEN r.relname <> default_name THEN 'SEQUENCE NAME ' || seq ELSE '' END AS seqname,
           CASE WHEN attidentity = '' AND attnotnull AND r.relname = default_name
                     AND expr = format('nextval(%L::regclass)', seq)
                     AND s.seqtypid::regtype::text = ty
                THEN CASE ty WHEN 'smallint' THEN 'smallserial' WHEN 'integer' THEN 'serial'
                             WHEN 'bigint' THEN 'bigserial' END END AS serial_type,
           s.seqtypid::regtype::text AS seqtype, r.relpersistence AS seqpersistence
    FROM cols LEFT JOIN pg_sequence s ON s.seqrelid = cols.seq::regclass
    LEFT JOIN pg_class r ON r.oid = s.seqrelid
), owned AS (
    -- A renamed or nonstandard serial must not reference the original sequence.
    SELECT * FROM fields WHERE seq IS NOT NULL AND attidentity = ''
            AND (serial_type IS NULL OR opts <> '')
), parts AS (
    SELECT attnum AS pos, col AS name, col || ' ' ||
           CASE WHEN serial_type IS NOT NULL AND opts = '' THEN serial_type ELSE ty || coll ||
                CASE WHEN attidentity <> '' THEN ' GENERATED ' ||
                          CASE attidentity WHEN 'a' THEN 'ALWAYS' ELSE 'BY DEFAULT' END || ' AS IDENTITY' ||
                          CASE WHEN seqname = '' AND opts = '' THEN ''
                               ELSE ' (' || trim(seqname || ' ' || opts) || ')' END
                     WHEN attgenerated <> '' THEN ' GENERATED ALWAYS AS (' || expr || ')' ||
                          CASE attgenerated WHEN 'v' THEN ' VIRTUAL' ELSE ' STORED' END
                     WHEN expr IS NOT NULL THEN ' DEFAULT ' || expr ELSE '' END END ||
           CASE WHEN attnotnull THEN ' NOT NULL' ELSE '' END AS def
    FROM fields
    UNION ALL
    SELECT 100000, k.conname::text, format('CONSTRAINT %I %s', k.conname, pg_get_constraintdef(k.oid))
    FROM tab JOIN pg_constraint k ON k.conrelid = tab.oid
    WHERE k.contype IN ('p','u','c','x') AND k.convalidated
), statements AS (
    SELECT 1 AS pos, attnum AS ord, format('CREATE %sSEQUENCE %s AS %s%s;',
           CASE seqpersistence WHEN 'u' THEN 'UNLOGGED ' ELSE '' END, seq, seqtype,
           CASE opts WHEN '' THEN '' ELSE ' ' || opts END) AS stmt FROM owned
    UNION ALL
    SELECT 2, 0, 'CREATE ' || CASE relpersistence WHEN 'u' THEN 'UNLOGGED ' ELSE '' END ||
           'TABLE ' || target || E' (\n  ' ||
           coalesce((SELECT string_agg(def, E',\n  ' ORDER BY pos, name) FROM parts), '') || E'\n);'
    FROM tab
    UNION ALL
    SELECT 3, attnum, format('ALTER SEQUENCE %s OWNED BY %s.%s;', seq, target, col) FROM owned, tab
    UNION ALL
    SELECT 4, 0, pg_get_indexdef(i.indexrelid) || ';'
    FROM tab JOIN pg_index i ON i.indrelid = tab.oid
    WHERE NOT EXISTS (SELECT FROM pg_constraint k WHERE k.conrelid = tab.oid
                      AND k.contype IN ('p','u','x') AND k.conindid = i.indexrelid)
    UNION ALL
    SELECT 5, 0, format('ALTER TABLE %s ADD CONSTRAINT %I %s;', target, k.conname, pg_get_constraintdef(k.oid))
    FROM tab JOIN pg_constraint k ON k.conrelid = tab.oid
    WHERE k.contype = 'f' OR (k.contype = 'c' AND NOT k.convalidated)
    UNION ALL
    SELECT 6, 0, format('COMMENT ON TABLE %s IS %L;', target, note) FROM tab WHERE note IS NOT NULL
    UNION ALL
    SELECT 6, attnum, format('COMMENT ON COLUMN %s.%s IS %L;', target, col, cols.note)
    FROM tab, cols WHERE cols.note IS NOT NULL
    UNION ALL
    SELECT 7, 0, format('COMMENT ON INDEX %s IS %L;', i.indexrelid::regclass,
                        obj_description(i.indexrelid,'pg_class'))
    FROM tab JOIN pg_index i ON i.indrelid = tab.oid
    WHERE obj_description(i.indexrelid, 'pg_class') IS NOT NULL
    UNION ALL
    SELECT 8, 0, format('COMMENT ON CONSTRAINT %I ON %s IS %L;', k.conname, target,
                        obj_description(k.oid,'pg_constraint'))
    FROM tab JOIN pg_constraint k ON k.conrelid = tab.oid
    WHERE k.contype IN ('p','u','f','c','x') AND obj_description(k.oid,'pg_constraint') IS NOT NULL
    UNION ALL
    SELECT 9, attnum, format('COMMENT ON SEQUENCE %s IS %L;', seq,
                            obj_description(seq::regclass,'pg_class'))
    FROM fields WHERE seq IS NOT NULL AND obj_description(seq::regclass,'pg_class') IS NOT NULL
)
-- A native dump must restore foreign keys (and comments on them) after all
-- tables and rows. Split at the source, never by searching inside SQL literals.
SELECT string_agg(stmt, E'\n' ORDER BY pos, ord, stmt) FILTER (WHERE NOT ($3 AND pos IN (5,8))),
       coalesce(string_agg(stmt, E'\n' ORDER BY pos, ord, stmt) FILTER (WHERE $3 AND pos IN (5,8)), '')
FROM statements

-- New helpers leave historical migration bytes and old writer behavior intact.
-- Version-3 writers validate input before COPY; unexpected casts must fail,
-- never replace a source financial value with NULL.
CREATE FUNCTION focus_numeric_v3(val TEXT) RETURNS NUMERIC AS $$
    SELECT nullif_text(val)::numeric
$$ LANGUAGE sql IMMUTABLE STRICT;

CREATE FUNCTION focus_timestamptz_v3(val TEXT) RETURNS TIMESTAMPTZ AS $$
    SELECT nullif_text(val)::timestamptz
$$ LANGUAGE sql STABLE STRICT SET timezone = 'UTC' SET datestyle = 'ISO, YMD';

CREATE FUNCTION focus_json_object_v3(val TEXT) RETURNS JSONB AS $$
DECLARE parsed JSONB;
BEGIN
    parsed := nullif_text(val)::jsonb;
    IF parsed IS NOT NULL AND jsonb_typeof(parsed) <> 'object' THEN
        RAISE EXCEPTION 'FOCUS JSON field must contain an object' USING ERRCODE = '22023';
    END IF;
    RETURN parsed;
END;
$$ LANGUAGE plpgsql IMMUTABLE STRICT;

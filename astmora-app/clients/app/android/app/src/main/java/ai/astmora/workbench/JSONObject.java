package ai.astmora.workbench;

import org.json.JSONException;

/** Drop-in JSON object for ported phone-side services. */
public class JSONObject extends org.json.JSONObject {
    public JSONObject() {
        super();
    }

    public JSONObject(String json) {
        copyInto(parse(json));
    }

    public JSONObject(org.json.JSONObject source) {
        copyInto(source);
    }

    @Override
    public JSONObject optJSONObject(String name) {
        org.json.JSONObject value = super.optJSONObject(name);
        return value == null ? null : new JSONObject(value);
    }

    @Override
    public JSONArray optJSONArray(String name) {
        org.json.JSONArray value = super.optJSONArray(name);
        return value == null ? null : new JSONArray(value);
    }

    @Override
    public JSONObject getJSONObject(String name) throws org.json.JSONException {
        return new JSONObject(super.getJSONObject(name));
    }

    public Integer getInteger(String name) {
        Object value = opt(name);
        if (value instanceof Number) return ((Number) value).intValue();
        if (value instanceof String) {
            try {
                return Integer.valueOf(((String) value).trim());
            } catch (NumberFormatException ignored) {
                return null;
            }
        }
        return null;
    }

    public String getString(String name, String fallback) {
        Object value = opt(name);
        return value == null ? fallback : String.valueOf(value);
    }

    private void copyInto(org.json.JSONObject source) {
        java.util.Iterator<String> keys = source.keys();
        while (keys.hasNext()) {
            String key = keys.next();
            try {
                super.put(key, wrapValue(source.opt(key)));
            } catch (JSONException error) {
                throw new IllegalArgumentException(error);
            }
        }
    }

    @Override
    public JSONObject put(String name, int value) {
        try {
            super.put(name, value);
            return this;
        } catch (JSONException error) {
            throw new IllegalArgumentException(error);
        }
    }

    @Override
    public JSONObject put(String name, long value) {
        try {
            super.put(name, value);
            return this;
        } catch (JSONException error) {
            throw new IllegalArgumentException(error);
        }
    }

    @Override
    public JSONObject put(String name, double value) {
        try {
            super.put(name, value);
            return this;
        } catch (JSONException error) {
            throw new IllegalArgumentException(error);
        }
    }

    @Override
    public JSONObject put(String name, boolean value) {
        try {
            super.put(name, value);
            return this;
        } catch (JSONException error) {
            throw new IllegalArgumentException(error);
        }
    }

    @Override
    public JSONObject put(String name, Object value) {
        try {
            super.put(name, value);
            return this;
        } catch (JSONException error) {
            throw new IllegalArgumentException(error);
        }
    }

    private static org.json.JSONObject parse(String value) {
        try {
            return new org.json.JSONObject(value);
        } catch (JSONException error) {
            throw new IllegalArgumentException(error);
        }
    }

    public static Object wrapValue(Object value) {
        if (value instanceof org.json.JSONArray) {
            return new JSONArray((org.json.JSONArray) value);
        }
        if (value instanceof org.json.JSONObject) {
            return new JSONObject((org.json.JSONObject) value);
        }
        return value;
    }
}

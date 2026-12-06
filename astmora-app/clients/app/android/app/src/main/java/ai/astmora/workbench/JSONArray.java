package ai.astmora.workbench;

import org.json.JSONException;

/** Drop-in JSON array for ported phone-side services. */
public class JSONArray extends org.json.JSONArray {
    public JSONArray() {
        super();
    }

    public JSONArray(String json) {
        copyFrom(parse(json));
    }

    public JSONArray(org.json.JSONArray source) {
        copyFrom(source);
    }

    public JSONArray(java.util.Collection<?> source) {
        if (source != null) {
            for (Object value : source) {
                put(wrapValue(value));
            }
        }
    }

    @Override
    public JSONObject optJSONObject(int index) {
        org.json.JSONObject value = super.optJSONObject(index);
        return value == null ? null : new JSONObject(value);
    }

    @Override
    public JSONObject getJSONObject(int index) throws JSONException {
        return new JSONObject(super.getJSONObject(index));
    }

    @Override
    public JSONArray optJSONArray(int index) {
        org.json.JSONArray value = super.optJSONArray(index);
        return value == null ? null : new JSONArray(value);
    }

    @Override
    public JSONArray getJSONArray(int index) throws JSONException {
        return new JSONArray(super.getJSONArray(index));
    }

    @Override
    public JSONArray put(Object value) {
        super.put(value);
        return this;
    }

    @Override
    public JSONArray put(int index, Object value) {
        try {
            super.put(index, value);
            return this;
        } catch (JSONException error) {
            throw new IllegalArgumentException(error);
        }
    }

    private void copyFrom(org.json.JSONArray source) {
        for (int index = 0; index < source.length(); index += 1) {
            try {
                super.put(index, wrapValue(source.opt(index)));
            } catch (JSONException error) {
                throw new IllegalArgumentException(error);
            }
        }
    }

    private static org.json.JSONArray parse(String value) {
        try {
            return new org.json.JSONArray(value);
        } catch (JSONException error) {
            throw new IllegalArgumentException(error);
        }
    }

    private static Object wrapValue(Object value) {
        if (value instanceof org.json.JSONArray) {
            return new JSONArray((org.json.JSONArray) value);
        }
        if (value instanceof org.json.JSONObject) {
            return new JSONObject((org.json.JSONObject) value);
        }
        return value;
    }
}

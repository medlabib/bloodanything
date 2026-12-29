import pytest
from normalizer import normalize_record


def test_basic_normalization():
    raw = '{" User ": "  Ada  ", "Count": "42", "Active": true}'
    assert normalize_record(raw) == '{"active":true,"count":42,"user":"Ada"}'


def test_sorted_keys_and_whitespace():
    raw = '{"Zeta":"  hello ","user":"Grace","Alpha":"7"}'
    assert normalize_record(raw) == '{"alpha":7,"user":"Grace","zeta":"hello"}'


def test_zero_string_and_unicode():
    raw = '{"user":"René","Score":"0"}'
    assert normalize_record(raw) == '{"score":0,"user":"René"}'


def test_preserves_non_digit_strings():
    raw = '{"user":"Linus","Note":"v1.2"}'
    assert normalize_record(raw) == '{"note":"v1.2","user":"Linus"}'


def test_missing_user_raises():
    with pytest.raises(ValueError, match="missing required field: user"):
        normalize_record('{"count":"5"}')


def test_invalid_json_raises():
    with pytest.raises(ValueError, match="invalid JSON payload"):
        normalize_record("{not-json")

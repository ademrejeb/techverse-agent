import unittest

from app.main import parse_limit


class ParseLimitTests(unittest.TestCase):
    def test_default_on_empty(self):
        self.assertEqual(parse_limit("", 25), 25)

    def test_default_on_invalid(self):
        self.assertEqual(parse_limit("nope", 25), 25)


if __name__ == "__main__":
    unittest.main()

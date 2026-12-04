#!/usr/bin/env python3
"""Black-box tests for the OpenAPI-to-JSON-Schema extraction command."""

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


SCRIPT = Path(__file__).with_name("extract-openapi-schemas.py")


class ExtractOpenApiSchemasTests(unittest.TestCase):
    def test_preserves_symbolic_enum_values_as_named_validated_alternatives(self):
        source = """\
openapi: 3.1.0
components:
  schemas:
    Falsifier:
      type: object
      properties:
        op:
          type: string
          description: Comparison operator.
          enum: [">=", "<=", ">", "<", "=="]
        state:
          type: string
          enum: [ready, stopped]
    Envelope:
      $ref: "#/components/schemas/Falsifier"
"""

        with tempfile.TemporaryDirectory() as directory:
            source_path = Path(directory) / "openapi.yaml"
            output_path = Path(directory) / "schemas.json"
            source_path.write_text(source)

            result = subprocess.run(
                [sys.executable, str(SCRIPT), str(source_path), str(output_path)],
                check=False,
                capture_output=True,
                text=True,
            )

            self.assertEqual(result.returncode, 0, result.stderr)
            generated = json.loads(output_path.read_text())

        definitions = generated["$defs"]
        operator = definitions["Falsifier"]["properties"]["op"]
        self.assertEqual(operator["description"], "Comparison operator.")
        self.assertEqual(
            operator["oneOf"],
            [
                {"$ref": "#/$defs/FalsifierOpGreaterThanOrEqual"},
                {"$ref": "#/$defs/FalsifierOpLessThanOrEqual"},
                {"$ref": "#/$defs/FalsifierOpGreaterThan"},
                {"$ref": "#/$defs/FalsifierOpLessThan"},
                {"$ref": "#/$defs/FalsifierOpEqual"},
            ],
        )
        self.assertEqual(
            definitions["FalsifierOpGreaterThanOrEqual"],
            {
                "type": "string",
                "const": ">=",
                "pattern": "^>=$",
                "minLength": 2,
                "maxLength": 2,
            },
        )
        self.assertEqual(
            definitions["Falsifier"]["properties"]["state"]["enum"],
            ["ready", "stopped"],
        )
        self.assertEqual(definitions["Envelope"]["$ref"], "#/$defs/Falsifier")


if __name__ == "__main__":
    unittest.main()

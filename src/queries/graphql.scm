; tree-sitter-graphql ships no highlight query.

(comment) @comment
(description) @comment.doc
(string_value) @string
(int_value) @number
(float_value) @number
(boolean_value) @boolean
(null_value) @constant
(enum_value) @constant

(named_type (name) @type)
(scalar_type_definition (name) @type)
(object_type_definition (name) @type)
(interface_type_definition (name) @type)
(union_type_definition (name) @type)
(enum_type_definition (name) @type)
(input_object_type_definition (name) @type)

(operation_definition (name) @function)
(fragment_name) @function
(field_definition (name) @property)
(input_value_definition (name) @property)
(argument (name) @property)
(object_field (name) @property)
(field (name) @property)

(variable) @variable.special
(directive) @attribute
(directive_definition "@" @attribute (name) @attribute)

[
  "query" "mutation" "subscription" "fragment" "on"
  "schema" "scalar" "type" "interface" "union" "enum" "input"
  "extend" "implements" "directive" "repeatable"
] @keyword

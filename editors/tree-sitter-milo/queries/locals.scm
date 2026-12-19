; Scopes
(source_file) @local.scope
(block_expression) @local.scope
(module_expression) @local.scope
(lambda_expression) @local.scope
(definition) @local.scope
(branch) @local.scope
(for_expression) @local.scope

; Definitions
(definition name: (identifier) @local.definition.function param: (_))
(definition name: (identifier) @local.definition.var)
(definition param: (identifier) @local.definition.parameter)
(definition param: (typed_pattern pattern: (identifier) @local.definition.parameter))
(lambda_expression param: (identifier) @local.definition.parameter)
(lambda_expression param: (typed_pattern pattern: (identifier) @local.definition.parameter))
(module_pattern_field name: (identifier) @local.definition.parameter)
(branch pattern: (identifier) @local.definition.var)
(for_expression pattern: (identifier) @local.definition.var)

; References
(identifier) @local.reference

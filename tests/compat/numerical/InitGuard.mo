model InitGuard
  parameter Real level = 1;
  Real inventory(start=level, fixed=true);
initial algorithm
  assert(inventory > 0, "OMOLA_D12_INIT_NONPOSITIVE: inventory must start positive");
equation
  der(inventory) = -2;
end InitGuard;

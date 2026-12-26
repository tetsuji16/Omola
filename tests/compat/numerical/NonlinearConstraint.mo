model NonlinearConstraint "Index-one DAE with a unique real algebraic root"
  Real x(start=1, fixed=true);
  Real z(start=2);
equation
  der(x) = -z;
  z + z^3 = 2*x + 8*x^3;
end NonlinearConstraint;

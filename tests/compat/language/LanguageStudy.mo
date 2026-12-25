// Original MIT-licensed Omola fixture.
package LanguageStudy
  partial model Dynamics
    parameter Real rate;
    Real inheritedState;
  initial equation
    inheritedState = 2;
  equation
    der(inheritedState) = rate;
  end Dynamics;

  model DefaultLaw
    extends Dynamics(rate = 1);
  end DefaultLaw;

  model AlternateLaw
    extends Dynamics(rate = 3);
  end AlternateLaw;

  model Wrapper
    replaceable model Law = DefaultLaw constrainedby Dynamics;
    Law law;
  end Wrapper;

  model DefaultCase
    Wrapper holder;
  end DefaultCase;

  model RedeclaredCase
    Wrapper holder(redeclare model Law = AlternateLaw);
  end RedeclaredCase;

  model IncompatibleLaw
    Real unrelated;
  equation
    unrelated = 0;
  end IncompatibleLaw;

  model InvalidRedeclaration
    Wrapper holder(redeclare model Law = IncompatibleLaw);
    // Even a compiler that lets the invalid constraining type through must
    // reject this missing interface member on flattening.
    Real requiredState = holder.law.inheritedState;
  end InvalidRedeclaration;

  model InvalidInitialEquation
    Real invalidInitialState;
  initial equation
    invalidInitialState = true;
  equation
    der(invalidInitialState) = 1;
  end InvalidInitialEquation;
end LanguageStudy;

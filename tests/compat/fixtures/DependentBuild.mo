// SPDX-License-Identifier: MIT
package TranslationStudy
model DependentBuild
  Modelica.Blocks.Sources.Constant drive(k=TranslationDependency.slope());
  Real x(start=1, fixed=true);
equation
  der(x)=drive.y;
  annotation(experiment(StartTime=0,StopTime=1,Interval=0.25,Tolerance=1e-8));
end DependentBuild;
end TranslationStudy;

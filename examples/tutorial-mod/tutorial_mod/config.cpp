class CfgPatches
{
	class TutorialMod
	{
		units[] = {};
		weapons[] = {};
		requiredVersion = 0.1;
		requiredAddons[] = {"DZ_Data"};
	};
};

class CfgMods
{
	class TutorialMod
	{
		dir = "TutorialMod";
		name = "Tutorial Mod";
		type = "mod";
		dependencies[] = {};

		class defs
		{
			class worldScriptModule
			{
				value = "";
				files[] = {"tutorial_mod/Scripts/4_World", "tutorial_mod/gui"};
			};
		};
	};
};

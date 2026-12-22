// Clean part of the tutorial fixture: hover, goto, references, rename,
// completion, signature help and inlay hints can be tried on these symbols.

typedef array<string> TutorialStringArray;

class TutorialBase
{
	int m_Health;

	void TutorialBase()
	{
		m_Health = 100;
	}

	int GetHealth()
	{
		return m_Health;
	}

	void SetHealth(int value)
	{
		m_Health = value;
	}
}

class TutorialDerived extends TutorialBase
{
	string m_Name;

	override int GetHealth()
	{
		return m_Health + 10;
	}

	void Rename(string newName)
	{
		m_Name = newName;
	}
}

class TutorialBox<Class T>
{
	T Value;

	T GetValue()
	{
		return Value;
	}

	void SetValue(T value)
	{
		Value = value;
	}
}

class TutorialHudHandler
{
	reference int m_Counter;

	void Increment()
	{
		m_Counter++;
	}
}

class TutorialMod
{
	TutorialDerived m_Item;
	TutorialBox<TutorialDerived> m_Box;
	TutorialHudHandler m_Hud;
	TutorialExternalThing m_External;

	void Init()
	{
		m_Item = new TutorialDerived();
		m_Item.SetHealth(50);
		m_Item.Rename("Sample");

		m_Box = new TutorialBox<TutorialDerived>();
		m_Box.SetValue(m_Item);
		TutorialDerived stored = m_Box.GetValue();

		m_External = new TutorialExternalThing();
		m_External.DoWork(42);
		int value = m_External.GetExternalValue();

#ifdef SERVER
		Print("server init: " + value);
#else
		Print("client init: " + stored.GetHealth());
#endif
	}

	void ShowHud()
	{
		TutorialWidget root = GetGame().GetWorkspace().CreateWidgets("tutorial_mod/gui/layouts/TutorialHud.layout");
		TutorialTextWidget title = TutorialTextWidget.Cast(root.FindAnyWidget("Title"));
		TutorialPanelWidget panel = TutorialPanelWidget.Cast(root.FindAnyWidget("Panel"));
		if (title)
		{
			title.SetText("Tutorial");
		}
	}
}
